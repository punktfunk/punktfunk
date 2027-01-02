//! Native `punktfunk/1` Hello → Welcome → Start negotiation.
//!
//! Pairing stays in `serve_session`: the delegated-approval wait must outlive this handshake
//! timeout and must release the session permit. This module then admits the client, negotiates
//! encode / audio / cursor, binds the data-plane UDP socket, and returns the values
//! `serve_session` needs to stand the session up. On `punktfunk/2` a client can instead be
//! sent to another host of the box before any `Welcome` ([`redirect`]).
//!
//! Evidence: `design/hi-res-audio.md`, `design/remote-desktop-sweep.md`.

use super::*;
use crate::library::game_override_terms;
use crate::native::bitrate::{
    audio_reserved_kbps, resolve_bitrate_kbps_for, session_pyrowave_bpp, EncDerive,
};
use crate::native::caps::{pen_reaches, LiveCaps};
use crate::native::geometry::{Intent, Tenure};
use crate::vdisplay::policy::{DisplayTarget, Topology};
use crate::vdisplay::{AppKind, OwnGamescope};
use punktfunk_core::abr::budget::FEC_ADAPTIVE_START;
use punktfunk_core::quic::v2::hello::{Role, RoleEcho, RoleReason, ScreenEcho, ScreenWish};
use punktfunk_core::quic::CodecPreference;

/// Encode tier and `0xD2` redundancy, budgeted against this session's video kbps.
///
/// [`plan_audio_budget`](punktfunk_core::audio::plan_audio_budget) may lower the operator's
/// `audio.quality` / `audio.redundancy` request; it never raises them. Audio rides QUIC
/// datagrams outside ABR, so this budget is the only cap.
///
/// Redundancy is decided once here, not when the link is losing packets: flipping `0xD2`
/// mid-session changes the wire tag and the decoder cannot re-derive the plane from a
/// datagram. `wants_redundancy` is the caller's answer — client cap and operator at
/// handshake, then the granted `HOST_CAP_AUDIO_RED` bit — so the audio thread re-derives
/// the same rung.
pub(super) fn audio_budget(
    wants_redundancy: bool,
    video_kbps: u32,
    channels: u8,
    layout: punktfunk_core::audio::AudioLayout,
) -> punktfunk_core::audio::AudioBudget {
    let configured = pf_host_config::config().audio_quality.as_deref();
    let requested = match configured {
        None => punktfunk_core::audio::AudioTier::default(),
        Some(s) => punktfunk_core::audio::AudioTier::parse(s).unwrap_or_else(|| {
            // Once: this runs per session; a typo in host.env must not warn on every connect.
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    value = %s,
                    "audio_quality (PUNKTFUNK_AUDIO_QUALITY) is not one of low/standard/high — \
                     using the default"
                );
            });
            punktfunk_core::audio::AudioTier::default()
        }),
    };
    punktfunk_core::audio::plan_audio_budget(
        video_kbps,
        channels,
        layout,
        requested,
        wants_redundancy,
    )
}

pub(super) fn redundancy_offered(client_caps: u8) -> bool {
    client_caps & punktfunk_core::quic::CLIENT_CAP_AUDIO_RED != 0
        && pf_host_config::config().audio_redundancy.unwrap_or(true)
}

/// Codec / rate / bits / frame length the `Welcome` states and the audio thread is built from.
/// Produced together by [`resolve_bitstream_plane`] or [`resolve_audio_plane`] so the two
/// cannot disagree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AudioPlane {
    /// [`AUDIO_CODEC_OPUS`](punktfunk_core::quic::AUDIO_CODEC_OPUS),
    /// [`AUDIO_CODEC_PCM`](punktfunk_core::quic::AUDIO_CODEC_PCM), or
    /// [`AUDIO_CODEC_AC3`](punktfunk_core::quic::AUDIO_CODEC_AC3) /
    /// [`AUDIO_CODEC_EAC3`](punktfunk_core::quic::AUDIO_CODEC_EAC3) on `0xD4`.
    pub codec: u8,
    pub rate_hz: u32,
    pub bits: u8,
    /// Frame duration in µs on the PCM plane, the access unit's label on `0xD4`; `0` on Opus
    /// (`0xC9` is a fixed 5 ms).
    pub frame_us: u16,
    /// Surround coupling the encoder uses: the client's ask when this host knows it, else legacy.
    pub layout: punktfunk_core::audio::AudioLayout,
}

impl AudioPlane {
    /// The rate the capture runs at: the plane's on PCM, else the Opus rate.
    pub(super) fn capture_rate_hz(&self) -> u32 {
        match self.is_pcm() {
            true => self.rate_hz,
            false => crate::audio::SAMPLE_RATE,
        }
    }

    /// Opus 48 kHz 16-bit — the failed-gate answer and the pre-hi-res wire form.
    fn opus() -> AudioPlane {
        AudioPlane {
            codec: punktfunk_core::quic::AUDIO_CODEC_OPUS,
            rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
            bits: punktfunk_core::audio::pcm::BITS_16,
            frame_us: 0,
            layout: punktfunk_core::audio::AudioLayout::Legacy,
        }
    }

    pub fn is_pcm(self) -> bool {
        self.codec == punktfunk_core::quic::AUDIO_CODEC_PCM
    }

    /// AC-3 / E-AC-3 on `0xD4`.
    pub fn is_bitstream(self) -> bool {
        punktfunk_core::audio::bitstream::is_bitstream(self.codec)
    }

    /// What a lossless plane falls back to when its capture loses the promised rate: 48 kHz
    /// Opus in the same coupling, which the capturer resamples to.
    pub(super) fn opus_fallback(self) -> AudioPlane {
        AudioPlane {
            layout: self.layout,
            ..AudioPlane::opus()
        }
    }

    /// This plane as the desktop stream's `AudioConfig` from `first_seq` on.
    pub(super) fn config(
        self,
        channels: u8,
        epoch: u8,
        first_seq: u32,
        redundant: bool,
    ) -> punktfunk_core::quic::v2::msg::AudioConfig {
        punktfunk_core::quic::v2::msg::AudioConfig {
            stream: 0,
            epoch,
            codec: self.codec,
            rate_hz: self.rate_hz,
            bits: self.bits,
            channels,
            layout: self.layout.wire(),
            frame_us: self.frame_us,
            redundant,
            first_seq,
        }
    }

    /// Read the plane back off the sent [`Welcome`]. Recomputing it would let encoder and client drift.
    pub(super) fn from_welcome(w: &Welcome) -> AudioPlane {
        AudioPlane {
            codec: w.audio_codec,
            rate_hz: w.audio_rate_hz,
            bits: w.audio_bits,
            frame_us: w.audio_frame_us,
            layout: punktfunk_core::audio::AudioLayout::from_wire(w.audio_layout)
                .unwrap_or_default(),
        }
    }
}

/// Max share of the session video bitrate the hi-res or passthrough plane may take.
///
/// Audio is outside ABR, so this is not "video adapts around 25 %". Separate from
/// [`plan_audio_budget`](punktfunk_core::audio::plan_audio_budget)'s 5 % Opus ladder: hi-res
/// is opt-in, never a new rung. Stereo 48/16 (1 536 kbps) needs ≥ 6.1 Mbps of video;
/// 176.4/24 7.1 (33.9 Mbps) needs ≥ 135.5. AC-3 5.1 (448 kbps) needs ≥ 1.8; E-AC-3 7.1
/// (1 024) ≥ 4.1.
const HIRES_MAX_VIDEO_SHARE_PCT: u32 = 25;

/// Blocks in one E-AC-3 access unit: 16 ms. AC-3 is always 6.
const EAC3_BLOCKS: u32 = 3;

/// The `0xD4` passthrough plane and the channel count it codes, for a client whose sink plays
/// AC-3 / E-AC-3 through (`asked` is [`Hello::audio_bitstreams`]). `None` when it asked for
/// neither or a gate declines; [`resolve_audio_plane`] then runs as if it had not asked.
///
/// E-AC-3 when offered, else AC-3, which has no 7.1 and codes it as 5.1. The rate is fixed per
/// layout ([`bitrate_kbps`](punktfunk_core::audio::bitstream::bitrate_kbps)) and must fit the
/// [`HIRES_MAX_VIDEO_SHARE_PCT`] share. An access unit fragments over datagrams, so any
/// datagram size carries it.
///
/// Pure, like [`resolve_audio_plane`].
pub(super) fn resolve_bitstream_plane(
    asked: u8,
    channels: u8,
    video_kbps: u32,
    max_datagram: Option<usize>,
) -> Option<(AudioPlane, u8)> {
    use punktfunk_core::audio::bitstream;
    use punktfunk_core::quic::{AUDIO_CODEC_AC3, AUDIO_CODEC_EAC3};
    let (codec, name) = if asked & bitstream::AUDIO_BITSTREAM_EAC3 != 0 {
        (AUDIO_CODEC_EAC3, "E-AC-3")
    } else if asked & bitstream::AUDIO_BITSTREAM_AC3 != 0 {
        (AUDIO_CODEC_AC3, "AC-3")
    } else {
        // Not logged: every ordinary client asks for neither.
        return None;
    };
    let mut coded = punktfunk_core::audio::normalize_channels(channels);
    if codec == AUDIO_CODEC_AC3 && coded == 8 {
        tracing::info!("AC-3 has no 7.1 — the passthrough plane codes 5.1");
        coded = 6;
    }
    let kbps = bitstream::bitrate_kbps(codec, coded);
    if kbps == 0 {
        // A layout the table has no rate for; none survives the fold today.
        return None;
    }
    if max_datagram.is_none() {
        tracing::info!(
            codec = name,
            "audio passthrough needs QUIC datagrams and this connection reports none available \
             — declining it"
        );
        return None;
    }
    let allowance = video_kbps.saturating_mul(HIRES_MAX_VIDEO_SHARE_PCT) / 100;
    if kbps > allowance {
        tracing::info!(
            codec = name,
            kbps,
            video_kbps,
            allowance_kbps = allowance,
            max_share_pct = HIRES_MAX_VIDEO_SHARE_PCT,
            "audio passthrough would take more of this session's bitrate than it can spare — \
             audio rides outside the ABR loop, so its cost comes off the top; declining it"
        );
        return None;
    }
    let frame_us = bitstream::frame_us(codec, EAC3_BLOCKS);
    tracing::info!(
        codec = name,
        channels = coded,
        kbps,
        frame_us,
        video_kbps,
        "audio passthrough resolved — the session runs the 0xD4 plane"
    );
    Some((
        AudioPlane {
            codec,
            rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
            bits: punktfunk_core::audio::pcm::BITS_16,
            frame_us,
            layout: punktfunk_core::audio::AudioLayout::Legacy,
        },
        coded,
    ))
}

/// Resolve the session audio plane. Returns [`AudioPlane::opus`] unless every gate holds.
///
/// Not a downgrade ladder: a 96/24 ask on a 48/24 link is declined, not quietly cheapened.
/// The client opens its device from the `Welcome`, so a different quality would be a product
/// choice this pass does not make.
///
/// Capture is asked whether it can actually deliver the rate: both backends accept a rate they
/// resample without error. Channel count is decided only by the frame ladder: a frame that
/// fits one datagram ([`pcm::frame_us_for`]), else, for a client that joins parts
/// (`client_parts`), one that fits the send buffer in parts ([`pcm::parted_frame_us_for`]).
/// `max_datagram` is `None` when the peer has no datagrams, in which case there is no audio
/// plane.
///
/// Pure: operator policy and the capture probe are arguments, not process state.
#[allow(clippy::too_many_arguments)] // one parameter per gate; a struct would only rename them
pub(super) fn resolve_audio_plane(
    client_asked: bool,
    operator_allows: bool,
    requested_rate_hz: u32,
    requested_bits: u8,
    channels: u8,
    capture_rate: crate::audio::CaptureRate,
    video_kbps: u32,
    max_datagram: Option<usize>,
    client_parts: bool,
) -> AudioPlane {
    use punktfunk_core::audio::pcm;
    // Not logged: every ordinary client skips this feature; the line would be noise.
    if !client_asked {
        return AudioPlane::opus();
    }
    if !operator_allows {
        tracing::info!(
            // The `audio_hires` row is off, from the console or PUNKTFUNK_AUDIO_HIRES=0.
            "hi-res audio requested but Lossless audio is off on this host \
             (PUNKTFUNK_AUDIO_HIRES) — the session uses Opus 48 kHz"
        );
        return AudioPlane::opus();
    }
    // No channel-count test here. `pcm::frame_us_for` is channel-aware; an early `!= 2` would override it.
    if !pcm::depth_is_supported(requested_bits) || !pcm::rate_is_supported(requested_rate_hz) {
        tracing::info!(
            requested_rate_hz,
            requested_bits,
            "hi-res audio was requested at a format this host does not carry (44 100 / 48 000 / \
             88 200 / 96 000 / 176 400 Hz, 16 or 24-bit) — the session uses Opus 48 kHz"
        );
        return AudioPlane::opus();
    }
    // Before Welcome: after the client opens its device at the promised rate the only move is silence.
    if !capture_rate.can_deliver(requested_rate_hz) {
        tracing::info!(
            requested_rate_hz,
            requested_bits,
            ?capture_rate,
            "hi-res audio was requested but this host's capture path can't deliver that rate — \
             the session uses Opus 48 kHz. On Windows, set the rate in the device's sound \
             properties; on Linux, capture of the host's own output (Where audio plays, or \
             PUNKTFUNK_STREAM_SINK=0) offers only that sink's running rate"
        );
        return AudioPlane::opus();
    }
    let cost_kbps = pcm::bitrate_kbps(requested_rate_hz, requested_bits, channels);
    let allowance = video_kbps.saturating_mul(HIRES_MAX_VIDEO_SHARE_PCT) / 100;
    if cost_kbps > allowance {
        tracing::info!(
            requested_rate_hz,
            requested_bits,
            cost_kbps,
            video_kbps,
            allowance_kbps = allowance,
            max_share_pct = HIRES_MAX_VIDEO_SHARE_PCT,
            "hi-res audio would take more of this session's bitrate than it can spare — audio \
             rides outside the ABR loop, so its cost comes off the top and ABR can neither see \
             nor reclaim it; the session uses Opus 48 kHz"
        );
        return AudioPlane::opus();
    }
    let Some(max_datagram) = max_datagram else {
        tracing::info!(
            "hi-res audio needs QUIC datagrams and this connection reports none available — the \
             session uses Opus 48 kHz"
        );
        return AudioPlane::opus();
    };
    // Channel count is only a multiplier for the ladder; `None` is the decline. One datagram
    // first: a part lost costs its whole frame. Packet rate is not policed here — the
    // affordability gate above is in bits.
    let (rate, bits) = (requested_rate_hz, requested_bits);
    let single = pcm::frame_us_for(rate, bits, channels, max_datagram);
    let parted = || pcm::parted_frame_us_for(rate, bits, channels, max_datagram);
    let Some(frame_us) = single.or_else(|| parted().filter(|_| client_parts)) else {
        tracing::info!(
            requested_rate_hz,
            requested_bits,
            channels,
            max_datagram,
            client_parts,
            "no hi-res frame fits this connection — the session uses Opus 48 kHz. One datagram \
             cannot hold the shortest frame of this format, and either the client does not join \
             parts (an older one) or the parts together exceed the datagram send buffer \
             (176.4 kHz 7.1)"
        );
        return AudioPlane::opus();
    };
    tracing::info!(
        rate_hz = requested_rate_hz,
        bits = requested_bits,
        frame_us,
        // 1 is the `0xD3` datagram; more is a frame sent as `0xD5` parts.
        parts = match single {
            Some(_) => 1,
            None => pcm::frame_parts(rate, bits, channels, frame_us, max_datagram)
                .map_or(0, |(parts, _)| parts),
        },
        cost_kbps,
        video_kbps,
        max_datagram,
        // `Declared` vs `Engine(96000)` are different grounds for the same yes.
        ?capture_rate,
        "hi-res audio resolved — the session runs the lossless PCM plane"
    );
    AudioPlane {
        codec: punktfunk_core::quic::AUDIO_CODEC_PCM,
        rate_hz: requested_rate_hz,
        bits: requested_bits,
        frame_us: frame_us as u16,
        layout: punktfunk_core::audio::AudioLayout::Legacy,
    }
}

/// Out-of-band cursor: client asked, capture can deliver metadata, `encoder` can blend.
///
/// The Welcome's `HOST_CAP_CURSOR` comes from this, and so does a rebuild's cursor plan on the
/// compositor it moves to. Denied, the host still composites wherever the backend can blend.
/// `worker` is a joiner's or a mirror's session, whose picture a capture worker takes.
pub(super) fn cursor_forward(
    client_caps: u8,
    compositor: Option<crate::vdisplay::Compositor>,
    codec: crate::encode::Codec,
    bit_depth: u8,
    hdr: bool,
    worker: bool,
    encoder: &crate::encode::Resolved,
) -> bool {
    if client_caps & punktfunk_core::quic::CLIENT_CAP_CURSOR == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        // Same CUDA prediction `SessionPlan` makes; it picks the backend.
        let cuda_planned = !encoder.zero_copy_is_vaapi() && crate::zerocopy::enabled();
        let _ = worker;
        compositor.is_some_and(|c| c.pointer().carries_metadata())
            && encoder.cursor_blend_capable(codec, cuda_planned, bit_depth == 10, hdr)
    }
    #[cfg(target_os = "windows")]
    {
        // Windows: the v5 IddCx hardware-cursor channel. Without it DWM paints the pointer
        // into the IDD frame and a second copy doubles it. The encoder is not consulted: the
        // driver blends the pointer on the capture-mouse flip; no Windows encode backend blends.
        // A capture worker's picture carries the pointer already.
        let _ = (compositor, codec, bit_depth, hdr, encoder);
        !worker && crate::windows::idd::hw_cursor_capable()
    }
    #[cfg(target_os = "macos")]
    {
        // Every session's stream is its own, a mirror's and a joiner's too, and paints the
        // pointer on the capture-mouse flip; no encoder blends. Its image must be readable now,
        // or the frames carry the pointer under the client's.
        let _ = (compositor, codec, bit_depth, hdr, worker, encoder);
        pf_capture::pointer_image_readable()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (compositor, codec, bit_depth, hdr, worker, encoder);
        false
    }
}

/// [`Hello::preferred_codec`] for the negotiation line. `none` is auto; a byte this build
/// does not know is `unknown` rather than blank.
fn codec_pref_label(preferred: CodecPreference) -> &'static str {
    match preferred {
        CodecPreference::None => "none",
        CodecPreference::Known(codec) => codec.label(),
        CodecPreference::Unknown(_) => "unknown",
    }
}

/// The line under a negotiation whose preference lost, naming the side that lacks the codec.
/// `preferred` and `picked` are the labels [`crate::encode::Codec::label`] gives.
fn codec_miss_note(miss: punktfunk_core::quic::CodecMiss, preferred: &str, picked: &str) -> String {
    use punktfunk_core::quic::CodecMiss;
    match miss {
        CodecMiss::Client => format!(
            "client prefers {preferred} but does not advertise it (no decoder) — \
             {picked} picked from the shared set"
        ),
        CodecMiss::Host => format!(
            "client prefers {preferred} but this host cannot encode it — \
             {picked} picked from the shared set"
        ),
        CodecMiss::Both => format!(
            "neither the client nor this host does {preferred} — \
             {picked} picked from the shared set"
        ),
    }
}

/// What [`negotiate`] settled, for the session runner.
pub(super) struct Negotiated {
    /// What the handshake settled, handed on whole to every part of the session.
    pub(super) terms: Arc<SessionTerms>,
    pub(super) welcome: Welcome,
    /// What the client calls itself; `None` from one that sent no label. Log only: two dialers
    /// from one device are told apart by that line.
    pub(super) client_label: Option<String>,
    /// The client's operating system, by its id; empty from one that did not say.
    pub(super) client_os: String,
    /// The settings preset the client dialled with.
    pub(super) preset: Option<crate::events::PresetRef>,
    /// The ABR wire features this client reads (`0` = none).
    pub(super) abr_features: u8,
    /// The client's end of the path; the default from a client that said nothing.
    pub(super) client_link: punktfunk_core::quic::LinkFacts,
    /// How far the client says its read stamps may be off, µs.
    pub(super) stamp_error_us: Option<u32>,
    /// A diagnostic session.
    pub(super) probe_only: bool,
    /// This host's end of the path, for every `StreamConfig`.
    pub(super) host_link: punktfunk_core::quic::HostLink,
    pub(super) prep: Option<super::stream::PrepHandle>,
    /// The isolation id of a session with planes of its own, until the planes take it. Freed
    /// before `reservation`, which a reconnect waits on.
    pub(super) isolation: std::sync::Mutex<Option<super::IsolationClaim>>,
    /// This connect's row in the admission table, until the planes register it. Dropped with
    /// the handshake when the session never gets that far.
    pub(super) reservation: std::sync::Mutex<Option<crate::vdisplay::admission::Reservation>>,
    /// Native feature bits in force ([`ServerHello::features`]).
    pub(super) features: punktfunk_core::quic::v2::features::FeatureSet,
    /// The profile this session plays as; `ServerHello` echoed its id.
    pub(super) resolved: crate::profiles::Resolved,
    /// The client asked for a game, and joining a shared screen or a VR session dropped it.
    pub(super) launch_dropped: bool,
    /// The VR session the `ServerHello` answered ([`open_vr`]).
    pub(super) vr: Option<super::stream::vr::VrSession>,
}

/// How long the host holds the connection after a `Redirect` or a `Rollover` for the client to
/// read it and leave. A close first could outrun the frame.
const REDIRECT_LINGER: std::time::Duration = std::time::Duration::from_secs(2);

/// One frame in place of a `ServerHello`, then the client's close. The caller closes after.
async fn answer_and_linger<M: punktfunk_core::quic::v2::msg::V2Message>(
    conn: &super::link::SessionLink,
    send: &mut super::link::CtlSend,
    answer: &M,
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    punktfunk_core::quic::v2::io::send(send, answer).await?;
    send.flush().await?;
    let _ = tokio::time::timeout(REDIRECT_LINGER, conn.closed()).await;
    Ok(())
}

/// Send the client to another host of this box instead of a `ServerHello`: the frame, then the
/// client's close, then ours. Placement by profile is the caller.
pub(crate) async fn redirect(
    conn: &super::link::SessionLink,
    send: &mut super::link::CtlSend,
    to: &punktfunk_core::quic::v2::msg::Redirect,
) -> Result<()> {
    answer_and_linger(conn, send, to).await?;
    conn.close(punktfunk_core::quic::QUIT_CLOSE_CODE, b"redirected");
    Ok(())
}

/// Tell the client to dial again with its ML-DSA-87 certificate, pinned to `host_pq`: the
/// `Rollover` frame, then the client's close. A client that does not know the frame stays, and
/// the caller's close answers it. Sent only while the host admits P-256, which `REFUSE_P256`
/// ends.
pub(crate) async fn rollover(
    conn: &super::link::SessionLink,
    send: &mut super::link::CtlSend,
    host_pq: &[u8; 32],
) {
    let answer = punktfunk_core::quic::v2::msg::Rollover { pin: *host_pq };
    if let Err(e) = answer_and_linger(conn, send, &answer).await {
        tracing::debug!(error = %format!("{e:#}"), "rollover answer not sent");
    }
}

/// What the handshake starts from: the admitted connection, its first `ClientHello`, and what
/// admission resolved. The negotiate phase builds it; [`negotiate`] takes it and its steps
/// borrow it.
pub(super) struct Negotiation<'a> {
    pub(super) conn: &'a super::link::SessionLink,
    /// The already-read `ClientHello`.
    pub(super) first: &'a ClientHello,
    pub(super) source: Punktfunk1Source,
    pub(super) frames: u32,
    /// `welcome` / `start` stamps; Welcome-time display prep threads this into pipeline-build.
    pub(super) bringup: &'a Arc<crate::bringup::Trace>,
    /// The session's flags, so Welcome-time display prep sees a vanished client: `stop` aborts
    /// a build retry, `lease_quit` rides into the display lease.
    pub(super) quit: &'a Arc<AtomicBool>,
    pub(super) lease_quit: crate::vdisplay::QuitFlag,
    pub(super) stop: &'a Arc<AtomicBool>,
    /// The scope's [`SessionScope::prep_done`]: teardown waits for a prep started here.
    pub(super) prep_done: std::sync::mpsc::SyncSender<()>,
    /// Effective grant mask and seconds until expiry (`0` = permanent), resolved at admission.
    pub(super) grants: u32,
    pub(super) expires_in_secs: u32,
    pub(super) resolved: crate::profiles::Resolved,
    pub(super) knobs: SessionKnobs,
    /// The `ServerHello`'s answer to the device's offered pin.
    pub(super) rollover: Option<[u8; 32]>,
    /// [`SessionHost::vr`](super::SessionHost::vr).
    pub(super) vr: Option<&'a Arc<super::stream::vr::VrHost>>,
    /// The management API's port, `0` on a host without one.
    pub(super) mgmt_port: u16,
}

/// Everything the handshake settled, built once by [`negotiate`] and handed on as an `Arc`: the
/// Welcome states it, and the Welcome-time prep, the control task and the stream read it here.
pub(in crate::native) struct SessionTerms {
    /// The client's Hello at the mode it gets: capped, then admitted.
    pub(in crate::native) hello: Hello,
    pub(in crate::native) codec: crate::encode::Codec,
    /// How this session holds its display.
    pub(in crate::native) tenure: Tenure,
    /// Admitted by `mode_conflict: join`: the owner's display, which this session shares.
    pub(in crate::native) joined: Option<crate::vdisplay::admission::LiveDisplay>,
    /// The mode the session gets, `hello.mode`, with the view it keeps and its framing.
    pub(in crate::native) intent: Intent,
    pub(in crate::native) compositor: Option<crate::vdisplay::Compositor>,
    /// Gamescope sub-mode as a value, not process env — a concurrent connect would overwrite env.
    pub(in crate::native) gamescope_route: Option<crate::vdisplay::GamescopeRoute>,
    /// The encode resolution the Welcome was negotiated against, kept for the session.
    pub(in crate::native) encoder: Arc<crate::encode::Resolved>,
    gamepad: GamepadPref,
    audio_channels: u8,
    /// The stream's depth, HDR verdict and chroma. Its `display_hdr` is the session's display
    /// lit in HDR; the Welcome's colour is the stream's, which is SDR while the content on that
    /// display is.
    pub(in crate::native) verdict: Verdict,
    /// [`FormatFacts::kept_hdr`], for the facts the stream keeps.
    pub(in crate::native) kept_hdr: Option<bool>,
    /// The colours the client asked to get at studio range.
    pub(in crate::native) studio_asked: crate::session_plan::StudioAsk,
    /// PyroWave's bits per pixel for this session: the client's quality, else the host's.
    pub(in crate::native) pyrowave_bpp: f64,
    /// `PUNKTFUNK_PYROWAVE_MAX_MBPS`, kbps, over every PyroWave pin of the session.
    pub(in crate::native) pyrowave_max_kbps: Option<u32>,
    /// The minimum QP of [`SessionKnobs::min_qp`]. `plan_for` says which sessions take it.
    pub(in crate::native) min_qp: crate::encode::MinQp,
    /// H.264/HEVC slices per frame ([`crate::session_plan::client_slices`]); 1 = single-slice.
    /// Amlogic decoders (Chromecast with Google TV) are reported to wedge on multi-slice.
    pub(in crate::native) slices: u32,
    pub(in crate::native) bitrate_kbps: u32,
    pub(in crate::native) shard_payload: usize,
    chacha: bool,
    audio_plane: AudioPlane,
    /// What the session's compositor lets it do. The Welcome states it, and the prepared display
    /// and the first cursor plan read its `cursor_forward`.
    pub(in crate::native) caps: LiveCaps,
    /// The client follows updates to [`Self::caps`] (`FEATURE_LIVE_CAPS`), so its session's
    /// cursor plan may turn forwarding on and off with the compositor.
    pub(in crate::native) follows_caps: bool,
    /// The host's rule decides the video rate: `PUNKTFUNK_HOST_ABR` is on, the client offered both
    /// features of [`FeatureSet::host_decides`], and the session streams at a rate it can follow.
    ///
    /// [`FeatureSet::host_decides`]: punktfunk_core::quic::v2::features::FeatureSet::host_decides
    pub(in crate::native) host_decides: bool,
    /// The audio reservation out of the wire budget, read off the Welcome.
    pub(in crate::native) audio_kbps: u32,
    /// What this session streams; `None` for a joiner, whose hello says `Shared`, or a synthetic
    /// source.
    screen: Option<ScreenEcho>,
    /// The screen this session wants ([`session_screen`]), which every open re-checks.
    pub(in crate::native) wanted: Option<crate::vdisplay::policy::DisplayTarget>,
    /// The topology its own screen opens under ([`session_screen`]); rebuilds reuse it.
    pub(in crate::native) topology: Option<crate::vdisplay::policy::Topology>,
    /// The role the Welcome states ([`role_echo`]).
    role: Option<RoleEcho>,
    /// The size the picture has on the client's glass, in millimetres. A cap or a game
    /// override fills the same glass, so it holds at every mode. `None` is unknown.
    pub(in crate::native) display_mm: Option<(u16, u16)>,
    /// The size of the whole monitor that picture is on, in millimetres. `None` takes the
    /// picture for the whole monitor.
    pub(in crate::native) monitor_mm: Option<(u16, u16)>,
}

impl SessionTerms {
    /// The connector of the monitor this session mirrors, if it mirrors one.
    pub(in crate::native) fn mirrored(&self) -> Option<&str> {
        mirrored(self.screen.as_ref())
    }

    /// `Hello::bitrate_kbps == 0`. A mode switch re-resolves PyroWave's pin either way, and an
    /// Automatic rate is held inside the new bounds. Another codec's explicit rate stays.
    pub(in crate::native) fn bitrate_auto(&self) -> bool {
        self.hello.bitrate_kbps == 0
    }

    /// The least and the most a PyroWave stream of `picture` in `format` uses; `None` for another
    /// codec.
    pub(in crate::native) fn pyrowave_bounds_kbps(
        &self,
        picture: &super::geometry::Picture,
        format: punktfunk_core::quic::VideoFormat,
    ) -> Option<(u32, u32)> {
        let chroma = if format.chroma_format == punktfunk_core::quic::CHROMA_IDC_444 {
            crate::encode::ChromaFormat::Yuv444
        } else {
            crate::encode::ChromaFormat::Yuv420
        };
        let (bpp, most) = (self.pyrowave_bpp, self.pyrowave_max_kbps);
        (format.codec == crate::encode::Codec::PyroWave).then(|| {
            super::bitrate::pyrowave_bounds_kbps(picture, chroma, format.bit_depth, bpp, most)
        })
    }

    /// The client's panel, threaded into the EDID CTA HDR block before `create` so host apps
    /// tone-map to it. `None` from an older client or an SDR panel: the EDID and 0xCE take
    /// built-in defaults.
    pub(in crate::native) fn client_hdr(&self) -> Option<pf_frame::HdrMeta> {
        self.hello
            .display_hdr
            .map(crate::encode::hdr_meta_from_wire)
    }
}

/// `encoder` once it knows its codecs and whether it draws a pointer. The first question opens
/// the driver, so a blocking thread calls this. The answers are kept, and every later read of
/// them is quick.
fn probed(encoder: Arc<crate::encode::Resolved>) -> Arc<crate::encode::Resolved> {
    encoder.wire_caps();
    #[cfg(target_os = "linux")]
    encoder.warm_cursor_blend();
    encoder
}

/// Whether this connect starts a gamescope, so the guess at its encoder asks gamescope's GPU and
/// not the desktop's. `replaces_game_mode` is asked only for a session the host routes.
#[cfg(any(target_os = "linux", test))]
fn guess_starts_gamescope(
    routed: bool,
    own: OwnGamescope,
    replaces_game_mode: impl FnOnce(OwnGamescope) -> bool,
) -> bool {
    let spawns = own == OwnGamescope::Always;
    spawns || (routed && replaces_game_mode(own))
}

/// Whether the GPU of the session's route, which encodes `routed_caps`, takes over from the GPU
/// that offered `codec`. Without that codec it does not, and each frame is copied across.
#[cfg(any(target_os = "linux", test))]
fn route_gpu_encodes(codec: crate::encode::Codec, routed_caps: u8) -> bool {
    let encodes = routed_caps & codec.bit() != 0;
    if !encodes {
        tracing::warn!(
            ?codec,
            "the session's GPU can't encode the codec picked; the GPU that offered it encodes"
        );
    }
    encodes
}

/// The session's codec on the GPU of its settled screen, which offers `offered`: `codec`, or the
/// Hello's next pick where that GPU lacks it, with the bitrate settled again. `fits` is that
/// GPU's own size check, for the codec and the Hello's mode.
#[cfg(any(target_os = "windows", test))]
fn codec_on_screen_gpu(
    hello: &mut Hello,
    mut codec: crate::encode::Codec,
    offered: u8,
    pinned: u8,
    fits: impl FnOnce(crate::encode::Codec, u32, u32) -> Result<()>,
) -> Result<crate::encode::Codec> {
    if offered & codec.bit() == 0 {
        codec = pick_codec(hello, offered, pinned)?;
        settle_bitrate(hello, codec);
    }
    fits(codec, hello.mode.width, hello.mode.height).context("session mode on the screen's GPU")?;
    Ok(codec)
}

/// `ClientHello` → `ServerHello` → `Ready`. Borrows the control streams; the caller keeps them
/// for mid-stream renegotiation. A joiner that can't stream the owner's HDR display, or the
/// format of a capture it shares, is refused before `ServerHello`.
pub(super) async fn negotiate(
    n: Negotiation<'_>,
    send: &mut super::link::CtlSend,
    recv: &mut super::link::CtlReader,
) -> Result<Negotiated> {
    let mut hello = n.first.hello.clone();
    // Linux: the GPU this connect most likely lands on: a dedicated launch's, a Game Mode
    // takeover's or the desktop's. The route settles it below.
    #[cfg(target_os = "linux")]
    let mut encoder = {
        let routed = matches!(n.source, Punktfunk1Source::Virtual) && !super::plays_seat_mode();
        let own = match routed {
            true => own_gamescope(&n, &hello, launch_game_mode_pref(&n, &hello)),
            false => OwnGamescope::Never,
        };
        tokio::task::spawn_blocking(move || {
            use crate::session_gpu::{encoder_on, observe_live, replaces_game_mode};
            observe_live();
            probed(encoder_on(guess_starts_gamescope(
                routed,
                own,
                replaces_game_mode,
            )))
        })
        .await
        .context("session GPU task")?
    };
    #[cfg(target_os = "windows")]
    let mut encoder = wanted_encoder(&n).await?;
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let encoder = tokio::task::spawn_blocking(|| probed(crate::encode::resolve()))
        .await
        .context("GPU task")?;
    // A test source or a network check encodes nothing on a GPU, so a box with no encoder serves
    // it, as H.264. The software source encodes H.264 only, so it offers H.264 alone even when
    // the box's GPU advertises HEVC or AV1.
    let is_vr = n
        .first
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_VR)
        && n.first.vr.is_some();
    let offered = |on: &crate::encode::Resolved| {
        offered_codecs(n.source, n.first.probe_only, is_vr, on.wire_caps())
    };
    // Pairing ran before this future: a client here is paired, or the host is `--open`.
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut codec = pick_codec(&hello, offered(&encoder), encoder.pinned_codec())?;
    settle_bitrate(&mut hello, codec);
    cap_mode(&n, &mut hello, codec);
    // The client's own intent, at the mode it gets before a join hands it the owner's.
    let asked = Intent::at_hello(hello.mode, n.first.view, &Tenure::of(None, false), codec);
    let asked_launch = hello.launch.is_some();
    preempt_own(&n).await;
    // A VR session takes no display: no admission, no compositor, no screen.
    let vr = open_vr(&n, &mut hello, codec, &encoder).await?;
    let (joined, reservation) = match vr {
        Some(_) => (None, None),
        None => {
            let (joined, reservation) =
                admit_mode(&n, &mut hello, codec, asked.view(), &encoder).await?;
            (joined, Some(reservation))
        }
    };
    let launch_dropped = asked_launch && hello.launch.is_none();

    encoder
        .validate_dimensions(codec, hello.mode.width, hello.mode.height)
        .context("client-requested mode")?;
    crate::encode::validate_refresh(hello.mode.refresh_hz).context("client-requested mode")?;

    // No display, but the keys and the mouse need a session to go to. A miss costs them, never the
    // connect.
    #[cfg(target_os = "linux")]
    let vr = match vr {
        Some((answer, mut session)) => {
            session.aim = aim_vr_input(n.stop.clone()).await;
            Some((answer, session))
        }
        None => None,
    };
    let (mut compositor, mut gamescope_route) = match vr {
        Some(_) => (None, None),
        None => negotiate_compositor(&n, &hello).await?,
    };
    // A joiner streams the owner's display, so it runs on the owner's compositor and route.
    if let Some((d, _)) = joined.as_ref().filter(|(d, _)| d.compositor.is_some()) {
        compositor = d.compositor;
        gamescope_route = d.route.clone();
    }
    #[cfg(target_os = "linux")]
    if compositor.is_some() {
        let route = gamescope_route.clone();
        let routed = tokio::task::spawn_blocking(move || {
            probed(crate::session_gpu::encoder_for(compositor, route.as_ref()))
        })
        .await
        .context("session GPU task")?;
        if route_gpu_encodes(codec, routed.wire_caps()) {
            encoder = routed;
        }
    }
    // A joiner of a monitor streams that monitor beside the owner, not the owner's display.
    let shares_display = joined.as_ref().is_some_and(|(d, _)| d.monitor.is_none());
    let SessionScreen {
        wanted,
        echo: screen,
        topology,
        role,
    } = match vr {
        Some(_) => SessionScreen::default(),
        None => {
            let owner = joined.as_ref().map(|(display, _)| display.clone());
            session_screen(&n, owner, compositor).await?
        }
    };
    // The settled screen's GPU encodes. It is not the one that offered when a monitor couldn't be
    // mirrored or the session joined a display, so the codec is picked again where it lacks it.
    #[cfg(target_os = "windows")]
    if joined.is_some() || screen.is_some() {
        encoder = screen_encoder(&n, shares_display, hello.mode, screen.as_ref()).await?;
        codec = codec_on_screen_gpu(
            &mut hello,
            codec,
            offered(&encoder),
            encoder.pinned_codec(),
            |codec, width, height| encoder.validate_dimensions(codec, width, height),
        )?;
    }
    let fit = punktfunk_core::video_fit::VideoFit::from_wire(hello.video_fit);
    let sharing = joined.as_ref().filter(|_| shares_display);
    let tenure = Tenure::of(
        sharing.map(|(_, view)| (fit, *view)),
        matches!(screen, Some(ScreenEcho::Monitor(_))),
    );
    let joined = joined.map(|(display, _)| display);
    let exact = runs_exact_rate(compositor, tenure.shares_capture());
    let intent = settle_intent(&mut hello.mode, asked.view(), &tenure, codec, exact);

    // Library launch is resolved after Welcome into `SessionContext.launch`. Do not write
    // `PUNKTFUNK_GAMESCOPE_APP`: process env races concurrent sessions and only gamescope's bare spawn reads it.

    // Env/cfg only; pads are created lazily by the input thread.
    let gamepad = resolve_gamepad(hello.gamepad, n.knobs.steam_force);

    // Capturer opens at this count (PipeWire pads silence; WASAPI AUTOCONVERTPCM up/downmixes).
    // Welcome echoes the value the audio thread will encode.
    let audio_channels = resolve_audio_channels(hello.audio_channels);
    let (isolation, held_rate) = claim_isolation(
        &n.resolved,
        joined.is_some(),
        compositor,
        gamescope_route.as_ref(),
    )
    .await?;
    tracing::info!(
        requested = hello.audio_channels,
        resolved = audio_channels,
        held_rate,
        "audio channels"
    );

    let mut facts = FormatFacts::of(
        &hello,
        crate::session_plan::StudioAsk::of(&n.first.features),
        compositor,
        gamescope_route.as_ref(),
        &n.knobs,
        joined.as_ref(),
        follows_source(&n.first.features, &tenure),
        mirrored(screen.as_ref()),
    );
    if vr.is_some() {
        facts = facts.of_vr();
    }
    #[cfg(target_os = "linux")]
    if joined.is_none() && !tenure.mirrors() {
        if let Some(c) = compositor {
            let route = gamescope_route.clone();
            let isolation = isolation.as_ref().map(|claim| claim.0.clone());
            let mode = intent.mode();
            let fingerprint = n.conn.peer_fingerprint().map(hex::encode);
            let (launch, profile) = (hello.launch.clone(), n.resolved.clone());
            facts.kept_hdr = tokio::task::spawn_blocking(move || {
                let starts = || super::launch::title_to_start(launch.as_deref(), &profile);
                crate::session_launch::kept_range(
                    c,
                    route.as_ref(),
                    isolation,
                    mode,
                    fingerprint.as_deref(),
                    starts,
                )
            })
            .await
            .context("kept display task")?;
        }
    }
    let kept_hdr = facts.kept_hdr;
    let studio_asked = facts.studio_asked;
    // The range a joiner must stream: a shared capture's own, on a display lit either way.
    let owner_stream = (joined.as_ref().filter(|_| shares_display)).map(|d| d.stream_hdr());
    let verdict = negotiate_video_format(facts.clone(), codec, encoder.clone(), hello.mode).await?;
    let Verdict {
        bit_depth,
        hdr: session_hdr,
        chroma,
        ..
    } = verdict;
    if owner_stream
        .is_some_and(|o| crate::vdisplay::admission::joined_hdr(o, session_hdr).is_none())
    {
        // Out of the table first, as `admit_mode`'s refusal.
        drop(reservation);
        let said = super::Said::new(
            "close_join_needs_hdr",
            crate::vdisplay::admission::JOIN_NEEDS_HDR,
        );
        n.conn.refuse_said(REJECT_BUSY_CODE, &said).await;
        anyhow::bail!("join refused: the shared display is HDR and this session can't be");
    }
    let resolved = (bit_depth, session_hdr, chroma);
    if let Some(Err(gap)) = facts.joined_format(codec, &encoder, resolved) {
        drop(reservation);
        let (id, text) = gap.said();
        n.conn
            .refuse_said(REJECT_BUSY_CODE, &super::Said::new(id, text))
            .await;
        anyhow::bail!("join refused: this session can't take the shared capture's {gap:?}");
    }

    // After depth + chroma: PyroWave Automatic is a ~bpp pin that scales with both, at the
    // client's quality when it sent one.
    let pyrowave_bpp = session_pyrowave_bpp(n.first.pyrowave_bpp_x100);
    let slices = crate::session_plan::client_slices(hello.video_caps, n.first.slices);
    // Priced at the picture the encoder means to take, as every build of the session prices it.
    let bitrate_kbps = resolve_bitrate_kbps_for(
        codec,
        hello.bitrate_kbps,
        &intent.picture(),
        chroma,
        bit_depth,
        pyrowave_bpp,
        n.knobs.pyrowave_max_kbps,
    );
    tracing::info!(
        requested_kbps = hello.bitrate_kbps,
        resolved_kbps = bitrate_kbps,
        pyrowave_bpp,
        "encoder bitrate"
    );

    let shard_payload = shard_payload(&n, &hello).await;
    let chacha = wants_chacha(&hello);
    // AC-3 codes 7.1 as 5.1: Welcome, capture and encoder all take the plane's count.
    let (audio_plane, audio_channels) =
        negotiate_audio_plane(&n, &hello, audio_channels, held_rate, bitrate_kbps).await?;
    let display_mm = n.conn.picture_mm(n.first.display_mm);
    let monitor_mm = n.first.monitor_mm;
    let caps = LiveCaps::on(
        compositor,
        gamescope_route.as_ref(),
        cursor_forward(
            hello.client_caps,
            compositor,
            codec,
            bit_depth,
            session_hdr,
            tenure.shares_capture(),
            &encoder,
        ),
    );
    let mut terms = SessionTerms {
        hello,
        codec,
        tenure,
        joined,
        intent,
        compositor,
        gamescope_route,
        encoder,
        gamepad,
        audio_channels,
        verdict,
        kept_hdr,
        studio_asked,
        pyrowave_bpp,
        pyrowave_max_kbps: n.knobs.pyrowave_max_kbps,
        min_qp: n.knobs.min_qp,
        slices,
        bitrate_kbps,
        shard_payload,
        chacha,
        audio_plane,
        caps,
        follows_caps: n
            .first
            .features
            .has(punktfunk_core::quic::v2::registry::FEATURE_LIVE_CAPS),
        host_decides: n.knobs.host_abr
            && n.first.features.host_decides()
            && !n.first.probe_only
            && matches!(
                n.source,
                Punktfunk1Source::Virtual | Punktfunk1Source::SyntheticAbr(_)
            ),
        // Read off the Welcome below.
        audio_kbps: 0,
        screen,
        wanted,
        topology,
        role,
        display_mm,
        monitor_mm,
    };
    let welcome = welcome(&n, &terms);
    terms.audio_kbps = audio_reserved_kbps(&welcome);
    let terms = Arc::new(terms);
    let (answer, vr) = vr.unzip();
    let server_hello = server_hello(&n, &terms, welcome, answer);
    let host_link = crate::telemetry::net_health::host_link(
        n.conn.local_ip(),
        n.conn.v2().map(|v2| &*v2.media_socket),
    );
    punktfunk_core::quic::v2::io::send(send, &server_hello).await?;
    n.bringup.mark("welcome");
    let prep = prepare_at_welcome(&n, &terms, &server_hello.welcome);

    let (ty, body) = recv.read_frame().await?;
    punktfunk_core::quic::v2::msg::decode::<Ready>(ty, &body)
        .map_err(|e| anyhow!("Ready decode: {e:?}"))?;
    n.bringup.mark("start");
    // `wire_mtu::spawn_watch` is started by `wire_session` once the control-task channels
    // exist; it also drives mid-session shard renegotiation (needs the control writer).
    Ok(Negotiated {
        terms,
        welcome: server_hello.welcome,
        client_label: n.first.client_label.clone(),
        client_os: n.first.platform.clone().unwrap_or_default(),
        preset: n.first.preset.clone().map(Into::into),
        abr_features: n.first.abr_features,
        client_link: n.first.link,
        stamp_error_us: n.first.stamp_error_us,
        probe_only: n.first.probe_only,
        host_link,
        prep,
        reservation: std::sync::Mutex::new(reservation),
        isolation: std::sync::Mutex::new(isolation),
        features: server_hello.features,
        resolved: n.resolved,
        launch_dropped,
        vr,
    })
}

/// What [`session_screen`] settles.
#[derive(Default)]
struct SessionScreen {
    /// The screen wanted, which every open re-checks.
    wanted: Option<DisplayTarget>,
    /// The screen the Welcome states.
    echo: Option<ScreenEcho>,
    /// The topology an own screen opens under.
    topology: Option<Topology>,
    /// The role the Welcome states ([`role_echo`]).
    role: Option<RoleEcho>,
}

/// The screen this session wants, the one the Welcome states, the topology of its own screen
/// ([`crate::vdisplay::session_topology`]) and its role, decided once and logged. A joiner of
/// the display `joined` states no role, and a screen only where that is a monitor; a synthetic
/// source has no screen, so a wish there reads as no monitors. Blocks on a compositor read.
async fn session_screen(
    n: &Negotiation<'_>,
    joined: Option<crate::vdisplay::admission::LiveDisplay>,
    compositor: Option<crate::vdisplay::Compositor>,
) -> Result<SessionScreen> {
    let may_choose = n.grants & punktfunk_core::quic::GRANT_DISPLAY != 0;
    let wish = n.first.screen_wish.clone();
    let settled = if matches!(n.source, Punktfunk1Source::Virtual) {
        let client = n.conn.peer_fingerprint();
        let wish = wish.clone();
        tokio::task::spawn_blocking(move || {
            // Only a wish pays for the monitor read: every connect would wait on it otherwise.
            let desk = joined.is_none() && crate::vdisplay::desk(compositor, wish.is_some());
            settle_screen(client, may_choose, wish, joined, compositor, desk)
        })
        .await
        .context("resolve screen task")?
    } else {
        let role = role_echo(wish.is_some(), may_choose, false, None, false, false);
        SessionScreen {
            role,
            ..SessionScreen::default()
        }
    };
    let role = settled.role;
    tracing::info!(
        wish = wish.as_ref().map_or_else(|| "none".into(), ToString::to_string),
        role = ?role.and_then(|r| r.role),
        reason = ?role.map(|r| r.reason),
        "session screen role"
    );
    Ok(settled)
}

/// The resolution that offers codecs before the session's screen is settled: on the GPU of the
/// monitor this session would mirror, else the selected GPU. A VR session has no screen.
/// Lights and releases nothing. Blocks on a monitor read when the Hello carries a wish, and for
/// a device that joins the desk.
#[cfg(target_os = "windows")]
async fn wanted_encoder(n: &Negotiation<'_>) -> Result<Arc<crate::encode::Resolved>> {
    let vr = n.vr.is_some() && n.first.vr.is_some();
    let no_screen = vr || !matches!(n.source, Punktfunk1Source::Virtual);
    let client = n.conn.peer_fingerprint();
    let may_choose = n.grants & punktfunk_core::quic::GRANT_DISPLAY != 0;
    let wish = n.first.screen_wish.clone();
    tokio::task::spawn_blocking(move || {
        if no_screen {
            return probed(crate::encode::resolve());
        }
        let fp = crate::vdisplay::policy::fp_hex(client);
        let desk = crate::vdisplay::desk(None, wish.is_some());
        let (row, pinned) = crate::vdisplay::set_screen(None, fp.as_deref(), may_choose);
        let wished = asked(wish.as_ref(), may_choose, desk, pinned, true);
        let screen = wished.map_or(row, |(screen, _)| screen);
        probed(crate::windows::idd::encoder_on(&screen))
    })
    .await
    .context("screen GPU task")
}

/// The resolution of the GPU that encodes a settled session: the shared display's for a joiner
/// at the owner's `mode`, the monitor's for a mirror, else the selected GPU.
#[cfg(target_os = "windows")]
async fn screen_encoder(
    n: &Negotiation<'_>,
    joined: bool,
    mode: punktfunk_core::Mode,
    screen: Option<&ScreenEcho>,
) -> Result<Arc<crate::encode::Resolved>> {
    use crate::windows::idd::{encoder_on, encoder_on_joined};
    let client = n.conn.peer_fingerprint();
    let monitor = match screen {
        Some(ScreenEcho::Monitor(c)) => Some(DisplayTarget::Monitor(c.clone())),
        _ => None,
    };
    tokio::task::spawn_blocking(move || {
        probed(match monitor {
            _ if joined => encoder_on_joined(client, mode),
            Some(monitor) => encoder_on(&monitor),
            None => crate::encode::resolve(),
        })
    })
    .await
    .context("screen GPU task")
}

/// [`session_screen`] for a virtual display. The Hello's `wish` comes first while it counts
/// ([`asked`]), then the device's pick with the grant (`may_choose`), then the operator's. A
/// device that shares a monitor wants the screen of the stream it joins (`joined`) before all of
/// them. A monitor that cannot be mirrored now is stated as the session's own screen.
fn settle_screen(
    client: Option<[u8; 32]>,
    may_choose: bool,
    wish: Option<ScreenWish>,
    joined: Option<crate::vdisplay::admission::LiveDisplay>,
    compositor: Option<crate::vdisplay::Compositor>,
    desk: bool,
) -> SessionScreen {
    let fp = crate::vdisplay::policy::fp_hex(client);
    let policy = crate::vdisplay::policy::prefs().get();
    let (row, pinned) = match &joined {
        Some(owner) if policy.shares_monitor(fp.as_deref()) => (owner.screen(), false),
        Some(_) => crate::vdisplay::screen_target(fp.as_deref(), may_choose),
        None => crate::vdisplay::set_screen(compositor, fp.as_deref(), may_choose),
    };
    let primary = compositor.is_some_and(crate::vdisplay::Compositor::has_primary);
    let asked = asked(wish.as_ref(), may_choose, desk, pinned, primary);
    let wanted = asked.as_ref().map_or(row, |(screen, _)| screen.clone());
    if joined.as_ref().is_some_and(|owner| owner.monitor.is_none()) {
        return SessionScreen {
            wanted: Some(wanted),
            ..SessionScreen::default()
        };
    }
    let pick = crate::vdisplay::resolve_screen(client, Some(wanted.clone()));
    let mirrored = crate::vdisplay::mirrors(&pick.target);
    let echo = match pick.target.into_monitor() {
        Some(c) if mirrored => ScreenEcho::Monitor(c),
        _ => ScreenEcho::Own,
    };
    // A wished monitor that fell back.
    let unavailable = asked.is_some() && pick.reason.is_some();
    let (mut topology, mut held, mut got) = (None, false, None);
    if let (ScreenEcho::Own, Some(c)) = (&echo, compositor) {
        let want = asked.and_then(|(_, t)| t);
        let want = want.or_else(|| crate::vdisplay::wanted_topology(fp.as_deref(), may_choose));
        (topology, held) = crate::vdisplay::session_topology(client, want, c);
        let applied = topology.unwrap_or_else(|| crate::vdisplay::effective_topology(client));
        // Monitors this session wants on stay off under an earlier `only` screen.
        held |= applied != Topology::Exclusive
            && crate::vdisplay::monitors_off_by()
                .iter()
                .flatten()
                .any(|d| Some(d) != fp.as_ref());
        got = Some(crate::vdisplay::role_of(applied, primary));
    }
    let allowed = may_choose && !pinned;
    let role = || role_echo(wish.is_some(), allowed, desk, got, unavailable, held);
    SessionScreen {
        wanted: Some(wanted),
        role: joined.is_none().then(role).flatten(),
        echo: Some(echo),
        topology,
    }
}

/// What the Hello's `wish` asks while it counts: the screen, and the topology its own screen
/// opens under (`None` for a monitor). It counts with the grant (`may_choose`), on the `desk`,
/// and without the env pin (`pinned`). `main` is `second` where the desktop has no main screen
/// (`primary`). Nothing is stored.
fn asked(
    wish: Option<&ScreenWish>,
    may_choose: bool,
    desk: bool,
    pinned: bool,
    primary: bool,
) -> Option<(DisplayTarget, Option<Topology>)> {
    let own = |t| Some((DisplayTarget::Own, Some(t)));
    match wish.filter(|_| may_choose && desk && !pinned)? {
        ScreenWish::Only => own(Topology::Exclusive),
        ScreenWish::Main if primary => own(Topology::Primary),
        ScreenWish::Main | ScreenWish::Second => own(Topology::Extend),
        ScreenWish::Monitor(c) => Some((DisplayTarget::Monitor(c.clone()), None)),
    }
}

/// Tag 30: the role `got` (`None` for a copy of a monitor) and why it is not what a `wish`, or
/// with none nothing, asked. Off the `desk` there is no role, and only a wish is answered.
/// `allowed`: the device may choose and no env pin decides. `unavailable`: a wished monitor
/// fell back. `held`: an earlier session decided the monitors. Precedence 1, 4, 3, 2.
fn role_echo(
    wish: bool,
    allowed: bool,
    desk: bool,
    got: Option<Role>,
    unavailable: bool,
    held: bool,
) -> Option<RoleEcho> {
    let reason = match () {
        _ if wish && !allowed => RoleReason::NotAllowed,
        _ if wish && !desk => RoleReason::NoMonitors,
        _ if !desk => return None,
        _ if unavailable => RoleReason::Unavailable,
        _ if held => RoleReason::MonitorsHeld,
        _ => RoleReason::AsAsked,
    };
    let role = got.filter(|_| desk);
    Some(RoleEcho { role, reason })
}

/// The Welcome's shard payload. Before Welcome: a path a previous session proved jumbo is given
/// a bounded moment to re-prove itself on this connection (`negotiated_shard_payload` awaits it).
async fn shard_payload(n: &Negotiation<'_>, hello: &Hello) -> usize {
    let mut shard_payload =
        wire_mtu::negotiated_shard_payload(n.conn, hello.max_shard_payload, n.knobs.wire_mtu).await;
    // A browser's video rides this connection's datagrams, which are smaller than a UDP payload
    // (QUIC and HTTP/3 framing come out of the same budget). Ask, falling back to the 1200 every
    // QUIC path guarantees; a shard that does not fit is dropped at send, and FEC cannot cover all.
    // The budget is net of the kind varint, and the carrier seals, so a packet adds its header.
    if n.conn.is_web() {
        let budget = n.conn.max_datagram_size().unwrap_or(1200);
        let p = budget.saturating_sub(punktfunk_core::packet::V2_HEADER_LEN);
        shard_payload =
            shard_payload.min((p - p % 2).max(punktfunk_core::config::MIN_SHARD_PAYLOAD));
    }
    shard_payload
}

/// ChaCha20 when the client asked (`VIDEO_CAP_CHACHA20`, soft-AES armv7) and the operator
/// kill-switch allows. Both ends derive the key from the connection's exporter.
fn wants_chacha(hello: &Hello) -> bool {
    let client_wants_chacha = hello.video_caps & punktfunk_core::quic::VIDEO_CAP_CHACHA20 != 0;
    let chacha = client_wants_chacha && pf_host_config::config().chacha20;
    tracing::info!(
        cipher = if chacha {
            "chacha20-poly1305"
        } else {
            "aes-128-gcm"
        },
        client_wants_chacha,
        "session cipher"
    );
    chacha
}

/// The Welcome for the settled terms: what the client opens its decoder, audio device and
/// input from.
fn welcome(n: &Negotiation<'_>, t: &SessionTerms) -> Welcome {
    Welcome {
        mode: t.hello.mode,
        fec: FecConfig {
            scheme: FecScheme::Gf16,
            // Static override pins it; else start mid-band and resize from the client's reports.
            fec_percent: n.knobs.fec_pct.unwrap_or(FEC_ADAPTIVE_START),
            max_data_per_block: 4096,
        },
        // Order: jumbo re-proof, `PUNKTFUNK_WIRE_MTU`, a prior session's learned path
        // budget, then the address family's default (`config::mtu1500_shard_payload_for`).
        // A browser's datagram size clamps it after. See `wire_mtu.rs`.
        shard_payload: t.shard_payload as u16,
        frames: match n.source {
            Punktfunk1Source::Synthetic => n.frames,
            // Unbounded; the client streams until we close.
            Punktfunk1Source::SyntheticAbr(..)
            | Punktfunk1Source::Virtual
            | Punktfunk1Source::Software => 0,
        },
        // Auto for the synthetic source (no compositor).
        compositor: t.caps.pref(),
        gamepad: t.gamepad,
        bitrate_kbps: t.bitrate_kbps,
        bit_depth: t.verdict.bit_depth,
        // Mastering metadata (ST.2086 + CLL) rides the 0xCE datagram. The range is the one the
        // session plan encodes at.
        color: punktfunk_core::quic::ColorInfo::for_session(
            t.verdict.hdr,
            crate::session_plan::full_range_for(
                &t.encoder,
                t.studio_asked,
                t.codec,
                t.verdict.hdr,
                t.verdict.bit_depth,
            ),
        ),
        chroma_format: crate::encode::chroma_idc(t.verdict.chroma),
        audio_channels: t.audio_channels,
        // Negotiated codec; the client must not assume HEVC.
        codec: t.codec,
        host_caps: welcome_host_caps(n, t),
        // `0` keeps the client's saved port: a host without a management API has none, and a
        // seat's answers on loopback only, so the box's stays the one its library comes from.
        mgmt_port: if pf_paths::seat::role().is_seat_host() {
            0
        } else {
            n.mgmt_port
        },
        // Mask and remaining lifetime from admission. Full-control permanent is `GRANT_ALL, 0`.
        grants: n.grants,
        expires_in_secs: n.expires_in_secs,
        // Resolved plane. Client opens from these, never from what it asked.
        // `audio_frame_us` is `0` on Opus (fixed 5 ms).
        audio_codec: t.audio_plane.codec,
        audio_rate_hz: t.audio_plane.rate_hz,
        audio_bits: t.audio_plane.bits,
        audio_frame_us: t.audio_plane.frame_us,
        // The coupling the encoder runs.
        audio_layout: t.audio_plane.layout.wire(),
        host_caps2: welcome_host_caps2(n.source, &t.caps),
    }
}

/// Whether a session on gamescope can move to a desktop mid-stream. A seat's own host follows
/// its seat's switches. The box's host moves to the live session on a Gaming/Desktop switch or a
/// capture loss, unless `PUNKTFUNK_COMPOSITOR` pins the backend.
fn can_leave_gamescope() -> bool {
    #[cfg(target_os = "linux")]
    if crate::native::plays_seat_mode() {
        return true;
    }
    pf_host_config::config().compositor.is_none()
}

/// The `ServerHello` around `welcome`. Settles the session's media suite, which keys the media,
/// offers the native features this session can run, states its screen and role, and tells a
/// joiner its screen is shared.
fn server_hello(
    n: &Negotiation<'_>,
    t: &SessionTerms,
    welcome: Welcome,
    vr: Option<punktfunk_core::quic::v2::vr::VrAnswer>,
) -> ServerHello {
    // A browser's media goes unsealed, inside WebTransport's own encryption.
    let suite = (!n.conn.is_web()).then_some(if t.chacha {
        punktfunk_core::crypto::MediaSuite::ChaCha20Poly1305
    } else {
        punktfunk_core::crypto::MediaSuite::Aes128Gcm
    });
    let session = n.conn.v2_session();
    session.settle(suite);
    let mut offered = punktfunk_core::quic::v2::features::FeatureSet::default()
        .with(punktfunk_core::quic::v2::registry::FEATURE_STREAM_CONFIG)
        .with(punktfunk_core::quic::v2::registry::FEATURE_PAD_WRITES)
        .with(punktfunk_core::quic::v2::registry::FEATURE_PROFILES)
        .with(punktfunk_core::quic::v2::registry::FEATURE_CLEAR_PLACEMENT)
        .with(punktfunk_core::quic::v2::registry::FEATURE_FORMAT_EPOCH)
        .with(punktfunk_core::quic::v2::registry::FEATURE_HDR_ASK)
        .with(punktfunk_core::quic::v2::registry::FEATURE_AUDIO_EPOCH)
        .with(punktfunk_core::quic::v2::registry::FEATURE_SCROLL_AXIS_UNITS)
        .with(punktfunk_core::quic::v2::registry::FEATURE_STUDIO_RANGE)
        .with(punktfunk_core::quic::v2::registry::FEATURE_STUDIO_RANGE_HDR)
        .with(punktfunk_core::quic::v2::registry::FEATURE_LIVE_CAPS)
        .with(punktfunk_core::quic::v2::registry::FEATURE_FRAME_REPORT)
        .with(punktfunk_core::quic::v2::registry::FEATURE_HOST_LOAD)
        .union(t.caps.features());
    // Further screens only where this session builds displays of its own. gamescope has one
    // output: there the screen set holds them back until the session moves to a desktop, so a
    // session that can never leave gamescope is not offered them. A VR session's further screen
    // is the room screen, which needs no display of its own.
    let own_displays = matches!(n.source, Punktfunk1Source::Virtual)
        && t.compositor
            .is_some_and(|c| !c.output().is_the_game() || can_leave_gamescope())
        && t.tenure.offers_screens();
    if vr.is_some() || own_displays {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_SCREENS);
    }
    if t.host_decides {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_HOST_DECIDES);
    }
    // Where the video loop follows a pause ([`Pause`](super::wiring::Pause)). A headset draws
    // the video for as long as it is worn, and a browser asks for no pause.
    let pauses = matches!(
        n.source,
        Punktfunk1Source::Virtual | Punktfunk1Source::SyntheticAbr(_)
    );
    if pauses && n.conn.as_quic().is_some() && vr.is_none() && !n.first.probe_only {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_VIDEO_PAUSE);
    }
    // The bit the audio plane resolved on ([`pcm_parts`]): the sender reads it back.
    if !n.conn.is_web() {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_PCM_PARTS);
    }
    // A sent file rides a quinn stream, which a browser has none of. The second bit is the
    // setting: without it the device says why and opens no stream.
    if n.conn.as_quic().is_some() {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_FILES);
        if pf_clipboard::takes_files() {
            offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_FILES_OPEN);
        }
        let target = super::clip_target(t.compositor, &Default::default());
        if super::shows_drags(&target) {
            offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_FILE_DRAG);
        }
    }
    // A client remembers it per host and offers its headset only where it was set. It waits for
    // the disk, for a bounded time: off the runtime's workers.
    if n.vr
        .is_some_and(|v| tokio::task::block_in_place(|| v.offered()))
    {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_VR_OFFER);
    }
    // The bit and the answer go together: a client refuses the bit without one.
    if vr.is_some() {
        offered = offered.with(punktfunk_core::quic::v2::registry::FEATURE_VR);
    }
    let features = n.first.features.intersect(offered);
    ServerHello {
        // The picture the Welcome's rate was priced at.
        picture: t.intent.picture().wire(welcome.mode),
        welcome,
        session_id: session.session_id,
        clock_origin_ns: session.clock.origin_ns(),
        suite,
        features,
        rollover: n.rollover,
        vr: vr.filter(|_| features.has(punktfunk_core::quic::v2::registry::FEATURE_VR)),
        profile: Some(n.resolved.id.clone()),
        screen: if t.tenure.join_live() {
            Some(ScreenEcho::Shared)
        } else {
            t.screen.clone()
        },
        role: t.role,
    }
}

/// Display prep once the Welcome is sent: its mode is final, and nothing in create→encoder
/// needs Start or the bound data plane. Windows only — Linux binds launch before create
/// (gamescope nests the command), which must not run if Start never arrives.
fn prepare_at_welcome(
    n: &Negotiation<'_>,
    t: &Arc<SessionTerms>,
    welcome: &Welcome,
) -> Option<super::stream::PrepHandle> {
    if !(matches!(n.source, Punktfunk1Source::Virtual)
        && t.compositor.is_some()
        && cfg!(target_os = "windows"))
    {
        return None;
    }
    let prep = super::stream::DisplayPrep {
        terms: t.clone(),
        client_identity: n.conn.peer_fingerprint(),
        // `bitrate_kbps` is the wire budget; the prep encoder opens at the derived video
        // rate, snapshotted at Welcome's initial FEC percent. The FEC watcher re-derives.
        // Further screens build after Welcome and take their shares then.
        enc_of: EncDerive::new(
            t,
            t.hello.mode.refresh_hz,
            welcome.fec.fec_percent,
            super::bitrate::SHARE_ALL,
        ),
    };
    super::stream::spawn_display_prep(
        prep,
        n.lease_quit.clone(),
        n.stop.clone(),
        n.bringup.clone(),
        n.prep_done.clone(),
    )
}

/// The longest a connect waits for the sessions it stopped: a stuck teardown costs it no more.
const RELEASE_CAP: std::time::Duration = std::time::Duration::from_millis(1500);

/// Waits until every stopped session has left the live set, its display lease dropped with it,
/// or [`RELEASE_CAP`] has passed.
async fn wait_released(stops: &[Arc<std::sync::atomic::AtomicBool>]) {
    wait_released_within(stops, RELEASE_CAP).await
}

/// [`wait_released`] under `cap`.
async fn wait_released_within(
    stops: &[Arc<std::sync::atomic::AtomicBool>],
    cap: std::time::Duration,
) {
    let deadline = tokio::time::Instant::now() + cap;
    while !crate::vdisplay::admission::all_gone(stops) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Codec bitmask this source offers a client: the GPU's probed caps for a live capture or VR
/// session, H.264 alone for non-VR [`Punktfunk1Source::Software`] (which encodes only H.264 even
/// when a GPU advertises HEVC or AV1), and H.264 fallback when a non-encoding test/probe source
/// runs on a box with no hardware encoder.
pub(super) fn offered_codecs(
    source: Punktfunk1Source,
    probe_only: bool,
    vr: bool,
    wire_caps: u8,
) -> u8 {
    if matches!(source, Punktfunk1Source::Software) && !vr {
        return punktfunk_core::quic::CODEC_H264;
    }
    let encodes = (matches!(source, Punktfunk1Source::Virtual) || vr) && !probe_only;
    match wire_caps {
        0 if !encodes => punktfunk_core::quic::CODEC_H264,
        caps => caps,
    }
}

/// `host_codecs` ∩ client advertised, honoring preference. A client with no preference takes the
/// Encoder row's `pinned` codec. A software host is H.264-only — refuse rather than send a
/// stream an HEVC-only client cannot decode. A host that offers no codec has no encoder at all
/// ([`NoEncoder`](super::NoEncoder)).
fn pick_codec(hello: &Hello, host_codecs: u8, pinned: u8) -> Result<crate::encode::Codec> {
    if host_codecs == 0 {
        return Err(anyhow::Error::msg(super::NoEncoder));
    }
    let wish = match hello.preferred_codec {
        CodecPreference::None => CodecPreference::from_byte(pinned),
        asked => asked,
    };
    let codec =
            punktfunk_core::quic::resolve_codec(hello.video_codecs, host_codecs, wish)
                .ok_or_else(|| {
                anyhow!(
                    "no shared video codec: client advertised 0x{:02x}, host can emit 0x{:02x} \
                     (a software-encode host produces H.264 — the client must advertise CODEC_H264)",
                    hello.video_codecs,
                    host_codecs
                )
            })?;
    // `preferred=` is the answer to "why not AV1?": the pick alone never says whether the
    // client asked for something else, and this is the line an operator greps.
    let preferred = codec_pref_label(hello.preferred_codec);
    tracing::info!(
        ?codec,
        preferred,
        client_codecs = format_args!("0x{:02x}", hello.video_codecs),
        host_codecs = format_args!("0x{host_codecs:02x}"),
        "video codec negotiated"
    );
    if let Some(miss) = punktfunk_core::quic::codec_preference_miss(
        hello.video_codecs,
        host_codecs,
        hello.preferred_codec,
    ) {
        tracing::info!("{}", codec_miss_note(miss, preferred, codec.label()));
    }
    Ok(codec)
}

/// The Hello's rate once the codec is known. The client reads the Welcome's codec through the
/// same rule, so both ends agree whether the session is Automatic, and every later read of
/// `hello.bitrate_kbps` sees the result.
fn settle_bitrate(hello: &mut Hello, codec: crate::encode::Codec) {
    let asked_kbps = hello.bitrate_kbps;
    hello.bitrate_kbps = punktfunk_core::quic::session_bitrate_kbps(
        asked_kbps,
        hello.preferred_codec,
        hello.video_codecs,
        codec.bit(),
    );
    if hello.bitrate_kbps != asked_kbps {
        tracing::info!(
            asked_kbps,
            codec = codec.label(),
            "stored rate was for PyroWave — this session runs Automatic"
        );
    }
}

/// Whether a session's own display on `compositor` runs a rate that is not whole hertz. A
/// shared display runs its owner's rate, which the stream then reports. No display at all
/// paces as asked.
pub(crate) fn runs_exact_rate(
    compositor: Option<crate::vdisplay::Compositor>,
    shared: bool,
) -> bool {
    !shared && compositor.is_none_or(|c| c.runs_fractional_rates())
}

/// `mode` at a rate this session delivers: its fraction where the display runs one
/// ([`runs_exact_rate`]), whole hertz elsewhere. A fraction left over from before a cap or a
/// join moved the whole rate names another rate and goes either way.
pub(crate) fn deliverable_rate(mode: punktfunk_core::Mode, exact: bool) -> punktfunk_core::Mode {
    let stated = mode.stating(mode.refresh_mhz);
    if exact {
        stated
    } else {
        stated.at_millihz(stated.refresh_hz.saturating_mul(1000))
    }
}

/// The Hello's intent at `mode`, put at a rate its display delivers. A display of the session's
/// own keeps the rate the client stated in mind, for a compositor that runs it; a joiner and a
/// mirror run the display's.
fn settle_intent(
    mode: &mut punktfunk_core::Mode,
    view: Option<(u32, u32)>,
    tenure: &Tenure,
    codec: crate::encode::Codec,
    exact: bool,
) -> Intent {
    let stated_mhz = mode.refresh_mhz;
    *mode = deliverable_rate(*mode, exact);
    let intent = Intent::at_hello(*mode, view, tenure, codec);
    if tenure.shares_capture() {
        return intent;
    }
    intent.stating(stated_mhz)
}

/// The operator's cap for this device, then the launched game's overrides in the session
/// profile's view, applied before mode-conflict and before Welcome: the client is told the mode
/// it actually gets, not a yes to 4K120 and then something else.
fn cap_mode(n: &Negotiation<'_>, hello: &mut Hello, codec: crate::encode::Codec) {
    let fp = crate::vdisplay::policy::fp_hex(n.conn.peer_fingerprint());
    let want = (hello.mode.width, hello.mode.height, hello.mode.refresh_hz);
    let capped = crate::vdisplay::policy::prefs().cap_mode(fp.as_deref(), want);
    if capped != want {
        tracing::info!(
            requested = %format_args!("{}x{}@{}", want.0, want.1, want.2),
            granted = %format_args!("{}x{}@{}", capped.0, capped.1, capped.2),
            "per-device mode cap applied"
        );
        hello.mode.width = capped.0;
        hello.mode.height = capped.1;
        hello.mode.refresh_hz = capped.2;
    }
    let Some(game) = hello.launch.clone() else {
        return;
    };
    let view = crate::library::View::session(&n.resolved);
    let Some(o) = crate::library::overrides_for(&view, &game) else {
        return;
    };
    let asked = (hello.mode, hello.video_caps, hello.gamepad);
    let held = game_override_terms(asked, &o, codec.max_dimension());
    if held != asked {
        let m = |m: punktfunk_core::Mode| format!("{}x{}@{}", m.width, m.height, m.refresh_hz);
        tracing::info!(
            game = %game,
            requested = %m(asked.0),
            granted = %m(held.0),
            hdr_off = held.1 != asked.1,
            gamepad = held.2.as_str(),
            "game override applied"
        );
        (hello.mode, hello.video_caps, hello.gamepad) = held;
    }
}

/// Stop this client's own earlier sessions, which skip their drain: its prior one (QUIC idle has
/// not fired), and on `punktfunk/2` the exact one a `resume` names. Waits for their release, so
/// this reconnect reuses the kept display. Its VR session is evicted from the driver's slot at
/// once. Runs before this connect registers, so it never stops itself.
async fn preempt_own(n: &Negotiation<'_>) {
    use crate::vdisplay::admission::{preempt_resumed, preempt_same_identity};
    let peer_fp = n.conn.peer_fingerprint();
    let mut own_zombies = preempt_same_identity(peer_fp);
    if let Some(id) = n.first.resume {
        for s in preempt_resumed(id, peer_fp) {
            if !own_zombies.iter().any(|z| Arc::ptr_eq(z, &s)) {
                own_zombies.push(s);
            }
        }
    }
    if !own_zombies.is_empty() {
        tracing::info!(
            count = own_zombies.len(),
            "reconnect: preempting this client's own zombie session(s) so the kept display is reused"
        );
        crate::vdisplay::admission::supersede(&own_zombies);
        wait_released(&own_zombies).await;
    }
    if n.vr
        .is_some_and(|host| host.preempt(peer_fp, n.first.resume))
    {
        tracing::info!(
            "reconnect: preempting this client's own vr session so the driver is reused"
        );
    }
}

/// The rate of a VR stream: `mode` as it is, unless a cap took it below the `asked_hz` of the
/// client. Then the fastest rate that rounds to the cap or less and that the headset shows
/// evenly: one of its `rates` (mHz), or one over 2 to 4, where each picture stays up for as many
/// refreshes. With no such rate the stream runs at the cap itself and judders: the cap binds, and
/// VR stays on.
fn even_vr_rate(mode: punktfunk_core::Mode, asked_hz: u32, rates: &[u32]) -> punktfunk_core::Mode {
    if mode.refresh_hz >= asked_hz {
        return mode;
    }
    let cap = 1..=mode.refresh_hz;
    let even = rates
        .iter()
        .flat_map(|mhz| (1..=4).map(move |n| mode.at_millihz(mhz / n)))
        .filter(|m| cap.contains(&m.refresh_hz))
        .max_by_key(|m| m.millihz());
    let granted = even.unwrap_or(mode);
    tracing::info!(
        cap_hz = mode.refresh_hz,
        granted_hz = %punktfunk_core::config::hz_decimal(granted.millihz()),
        even = even.is_some(),
        "vr rate under the cap"
    );
    granted
}

/// The VR session `n` asks for at `hello`'s mode, both eyes side by side, opened on the driver
/// socket. Only for a client that sets the VR bit and describes its headset, on the native plane
/// (a browser has no headset) and not for a probe. The mode is checked for `codec` before the
/// driver allocates a buffer: a mode no encoder takes is a refused connect. A host whose SteamVR
/// cannot serve refuses the connect with the reason ([`VrRefusal`]). A VR session another client
/// holds is stolen under `mode_conflict: steal`, else this connect is refused as busy: the
/// driver has one slot. A slot still held when this connect opens is busy too. `hello` then
/// holds the session's rate ([`even_vr_rate`]) and no launch, and no HDR unless the client
/// follows a format epoch to a panel that goes above SDR white. `None` is a plain session, and
/// `hello` is as it was.
///
/// [`VrRefusal`]: super::stream::vr::VrRefusal
async fn open_vr(
    n: &Negotiation<'_>,
    hello: &mut Hello,
    codec: crate::encode::Codec,
    encoder: &crate::encode::Resolved,
) -> Result<
    Option<(
        punktfunk_core::quic::v2::vr::VrAnswer,
        super::stream::vr::VrSession,
    )>,
> {
    let asked = n
        .first
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_VR);
    let headset = n.first.vr.as_ref().filter(|_| asked);
    let (Some(host), Some(headset)) = (n.vr, headset) else {
        return Ok(None);
    };
    if n.conn.is_web() || n.first.probe_only {
        return Ok(None);
    }
    let asked_hz = n.first.hello.mode.refresh_hz;
    let mode = even_vr_rate(hello.mode, asked_hz, &headset.refresh_mhz);
    encoder
        .validate_dimensions(codec, mode.width, mode.height)
        .context("client-requested vr mode")?;
    crate::encode::validate_refresh(mode.refresh_hz).context("client-requested vr mode")?;
    if let Some(refusal) = tokio::task::block_in_place(|| host.refusal()) {
        return Err(anyhow::Error::new(refusal).context("vr session refused"));
    }
    if let Some(live) = host.held() {
        admit_vr(n, host, live).await?;
    }
    let holder = super::stream::vr::VrHolder {
        identity: n.conn.peer_fingerprint(),
        session: n.conn.v2_session().session_id,
        stop: n.stop.clone(),
        quit: n.quit.clone(),
    };
    // The open counts its claim under the run lock, which an evicted session's start holds for
    // seconds while it clears what the last run left, creates its kept display or launches
    // SteamVR: off the runtime's workers.
    let clock = &n.conn.v2_session().clock;
    let opened = tokio::task::block_in_place(|| host.open(headset, mode, clock, holder));
    let opened = match opened {
        // Another ask took the slot first.
        Err(e) if e.is::<super::stream::vr::VrHeld>() => return Err(refuse_vr_busy(n).await),
        opened => opened?,
    };
    let Some(opened) = opened else {
        return Ok(None);
    };
    let follows = n
        .first
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_FORMAT_EPOCH);
    if !follows || headset.peak_over_sdr_white <= 1.0 {
        hello.video_caps &= !punktfunk_core::quic::VIDEO_CAP_HDR;
    }
    hello.mode = mode;
    hello.launch = None;
    Ok(Some(opened))
}

/// Another client's VR session holds the driver (its stop flag `live`): steal it where this
/// client's rule takes over ([`conflict_for`]), which frees the slot at once, else refuse this
/// connect as busy.
///
/// [`conflict_for`]: crate::vdisplay::policy::DisplayPolicyStore::conflict_for
async fn admit_vr(
    n: &Negotiation<'_>,
    host: &super::stream::vr::VrHost,
    live: Arc<AtomicBool>,
) -> Result<()> {
    use crate::vdisplay::policy::{fp_hex, prefs, ModeConflict};
    let fp = fp_hex(n.conn.peer_fingerprint());
    let conflict = prefs().conflict_for(fp.as_deref(), n.first.take_over);
    if conflict != ModeConflict::Steal {
        tracing::warn!(
            ?conflict,
            "vr asked while another client's vr session is live: busy"
        );
        return Err(refuse_vr_busy(n).await);
    }
    tracing::info!("mode-conflict: STEAL — preempting the live vr session");
    crate::session_status::taken(std::slice::from_ref(&live), fp.as_deref());
    host.steal(&live);
    Ok(())
}

/// Refuse this VR connect as busy, with the words: the driver's slot is another session's.
async fn refuse_vr_busy(n: &Negotiation<'_>) -> anyhow::Error {
    let busy = punktfunk_core::reject::RejectReason::Busy.message_id();
    n.conn
        .refuse_said(REJECT_BUSY_CODE, &super::Said::new(&busy, ""))
        .await;
    anyhow::Error::new(super::stream::vr::VrHeld)
}

/// Mode-conflict before Welcome, once [`preempt_own`] ran: join, steal or refuse a live session;
/// a join inside another connect's bring-up waits for it
/// ([`JOIN_WAIT`](crate::vdisplay::admission::JOIN_WAIT)). `Some` = joined: the owner's display
/// and the size this client shows it at, its kept `view` or else the mode it asked for. That
/// display names a monitor only where this client streams the monitor itself, at its own mode.
/// Same-client reconnect never conflicts. On a seat a hello that asked to take over steals where
/// the device's own rule has no screen to give it. The reservation is this connect's place in the
/// live set from here on: a later client conflicts with it, and a steal raises this session's
/// `stop`. A pad session has no row there, so no steal reaches it.
async fn admit_mode(
    n: &Negotiation<'_>,
    hello: &mut Hello,
    codec: crate::encode::Codec,
    view: Option<(u32, u32)>,
    encoder: &crate::encode::Resolved,
) -> Result<(
    Option<(crate::vdisplay::admission::LiveDisplay, (u32, u32))>,
    crate::vdisplay::admission::Reservation,
)> {
    use crate::vdisplay::admission::{admit_asking, Admission};
    let peer_fp = n.conn.peer_fingerprint();
    let mode = (hello.mode.width, hello.mode.height, hello.mode.refresh_hz);
    // `join` may wait out another connect's bring-up: off the runtime's workers.
    let (stop, asked) = (n.stop.clone(), n.first.take_over);
    let admitted = move || admit_asking(peer_fp, mode, stop, asked);
    let (decision, reservation) = tokio::task::spawn_blocking(admitted)
        .await
        .context("admission task")?;
    let joined = match decision {
        Admission::Separate => None,
        Admission::Join(m, mut display) => {
            let fp = crate::vdisplay::policy::fp_hex(peer_fp);
            let policy = crate::vdisplay::policy::prefs().get();
            // One capture feeds every session on a gamescope: a joiner takes that picture.
            let casts = display.format.is_none() && policy.shares_monitor(fp.as_deref());
            let monitor = display.monitor.take().filter(|_| casts);
            tracing::info!(
                requested =
                    %format_args!("{}x{}@{}", hello.mode.width, hello.mode.height, hello.mode.refresh_hz),
                live = %format_args!("{}x{}@{}", m.0, m.1, m.2),
                ?monitor,
                "mode-conflict: JOIN — sharing the live display"
            );
            let view = view.unwrap_or((hello.mode.width, hello.mode.height));
            if monitor.is_none() {
                hello.mode.width = m.0;
                hello.mode.height = m.1;
                hello.mode.refresh_hz = m.2;
            }
            display.monitor = monitor;
            // On gamescope the owner's game is the shared screen; this client's own title
            // would land in it.
            if display.compositor.is_some_and(|c| c.output().is_the_game())
                && hello.launch.take().is_some()
            {
                tracing::info!(
                    "mode-conflict: JOIN — this client's launch dropped; it shares the owner's game"
                );
            }
            Some((display, view))
        }
        Admission::Steal(victims) => {
            // A mode this session cannot encode fails below anyway: check it before the
            // victims lose their stream for nothing. A steal keeps the requested mode.
            encoder
                .validate_dimensions(codec, hello.mode.width, hello.mode.height)
                .context("client-requested mode")?;
            crate::encode::validate_refresh(hello.mode.refresh_hz)
                .context("client-requested mode")?;
            tracing::info!(
                victims = victims.len(),
                "mode-conflict: STEAL — preempting the live session(s)"
            );
            // The registry names the end and this device first; the flag alone also reaches a
            // victim still in bring-up, and the compat plane's own flag.
            let by = crate::vdisplay::policy::fp_hex(peer_fp);
            crate::session_status::taken(&victims, by.as_deref());
            for v in &victims {
                v.store(true, Ordering::SeqCst);
            }
            wait_released(&victims).await;
            None
        }
        Admission::Reject(reason) => {
            tracing::warn!("mode-conflict: REJECT — {reason}");
            // Out of the table before the refusal goes out, so a connect behind this one is
            // not refused by it. BUSY with no reason bytes: the client reads `ApplicationClosed`
            // and words `reject_busy`; the live mode stays in the log.
            drop(reservation);
            let busy = punktfunk_core::reject::RejectReason::Busy.message_id();
            n.conn
                .refuse_said(REJECT_BUSY_CODE, &super::Said::new(&busy, ""))
                .await;
            anyhow::bail!("{reason}");
        }
    };
    Ok((joined, reservation))
}

/// `Welcome::host_caps`: what this host does for this session, with the pen offer logged. Text,
/// the cursor channel and the pen are the compositor's to decide ([`LiveCaps`]). `0x80` is the
/// last bit; the next capability goes in [`welcome_host_caps2`].
fn welcome_host_caps(n: &Negotiation<'_>, t: &SessionTerms) -> u8 {
    // `injector` is the `PUNKTFUNK_PEN` row and the platform's `pen_supported` check; a failed
    // Windows probe logs its own error.
    tracing::info!(
        offered = t.caps.pen,
        row = pf_host_config::row_bool("PUNKTFUNK_PEN"),
        injector = crate::inject::pen_supported(),
        compositor_reads = pen_reaches(t.compositor) && crate::inject::uinput_reach_known(),
        "welcome pen offer"
    );
    // Sequence-gated gamepad snapshots; capable clients send those, not per-transition events.
    punktfunk_core::quic::HOST_CAP_GAMEPAD_STATE
        // Clipboard when operator policy and a platform backend both exist.
        | if pf_clipboard::cap_advertised() {
            punktfunk_core::quic::HOST_CAP_CLIPBOARD
        } else {
            0
        }
        | t.caps.host_caps()
        // `0xD2` only when offered, budgeted, and on Opus: it is undefined on `0xD3` and `0xD4`.
        // Stated here, not left to the audio thread.
        | if t.audio_plane.codec == punktfunk_core::quic::AUDIO_CODEC_OPUS
            && audio_budget(
                redundancy_offered(t.hello.client_caps),
                t.bitrate_kbps,
                t.audio_channels,
                t.audio_plane.layout,
            )
            .redundancy
        {
            punktfunk_core::quic::HOST_CAP_AUDIO_RED
        } else {
            0
        }
        | if super::pad_audio::host_cap(t.hello.client_caps, n.knobs.pad_audio) {
            punktfunk_core::quic::HOST_CAP_PAD_AUDIO
        } else {
            0
        }
        // Set only when the gate resolved to PCM, not "host could".
        | if t.audio_plane.is_pcm() {
            punktfunk_core::quic::HOST_CAP_AUDIO_HIRES
        } else {
            0
        }
}

/// `Welcome::host_caps2`. Touch is the compositor's to decide ([`LiveCaps`]).
fn welcome_host_caps2(source: Punktfunk1Source, caps: &LiveCaps) -> u8 {
    // Idle-keepalive re-encodes are marked `USER_FLAG_REPEAT` so client ABR treats an
    // unflagged AU as new content.
    punktfunk_core::quic::HOST_CAP2_REPEAT_MARK
        // The control loop feeds key edges into the input queue, so a client sends
        // them there and a lost release cannot hold a key.
        | punktfunk_core::quic::HOST_CAP2_INPUT_EDGES
        // Without the bit the client falls back to trackpad instead of sending contacts
        // the injector cannot land (wlroots) or cannot create a device for (Windows < 1809).
        | caps.host_caps2()
        // Without the bit the client converts Scroll to MouseScroll before the wire.
        | if crate::inject::scroll_supported() {
            punktfunk_core::quic::HOST_CAP2_SCROLL
        } else {
            0
        }
        // Invites the client's `Start` extension block, which is where it names itself.
        | punktfunk_core::quic::HOST_CAP2_EXT
        // The virtual path binds its data plane before its pipeline exists (bring-up trace:
        // `plane_bound` to `first_packet`) and serves the client's ramp in that gap. The
        // rate-following source holds its first frame back (`--bringup-ms`) to match. The
        // byte-pattern source has no such gap: video leaves at once.
        | match source {
            Punktfunk1Source::Virtual => punktfunk_core::quic::HOST_CAP2_RAMP,
            Punktfunk1Source::SyntheticAbr(shape) if shape.serve_ramp => {
                punktfunk_core::quic::HOST_CAP2_RAMP
            }
            _ => 0,
        }
}

/// How long a VR connect waits for its input. The handshake and the Mac's connect each end after
/// 10 s, so the other steps keep 6 s.
#[cfg(target_os = "linux")]
const VR_AIM_WITHIN: std::time::Duration = std::time::Duration::from_secs(4);

/// [`aim_vr_input`](crate::compositor_route::aim_vr_input) off the async thread, waited for at
/// most [`VR_AIM_WITHIN`]: a hand-back of Game Mode or a Steam that closes a game holds it for
/// longer. It then finishes by itself, or ends unused once `stop` is set. Input arrives once it
/// has finished, and the session starts SteamVR after it.
#[cfg(target_os = "linux")]
async fn aim_vr_input(
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> super::stream::vr::Aim {
    use super::stream::vr::Aim;
    let aim = move || {
        crate::compositor_route::aim_vr_input(|| stop.load(Ordering::SeqCst));
        #[cfg(test)]
        crate::compositor_route::tests::AIMS_ENDED.fetch_add(1, Ordering::SeqCst);
    };
    let mut aim = tokio::task::spawn_blocking(aim);
    match tokio::time::timeout(VR_AIM_WITHIN, &mut aim).await {
        Ok(Ok(())) => Aim::Settled,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "vr: input not aimed at the live session");
            Aim::Settled
        }
        Err(_) => {
            tracing::warn!(
                waited = ?VR_AIM_WITHIN,
                "vr: input not aimed yet, the connect goes on without it"
            );
            Aim::Running(aim)
        }
    }
}

/// Compositor for Welcome plus the gamescope route as a value; synthetic has neither. A seat's
/// own profile gets the seat's mode.
async fn negotiate_compositor(
    n: &Negotiation<'_>,
    hello: &Hello,
) -> Result<(
    Option<crate::vdisplay::Compositor>,
    Option<crate::vdisplay::GamescopeRoute>,
)> {
    // Resolve now so Welcome reports the backend we will drive. Synthetic has no compositor.
    // Blocking probes → spawn_blocking.
    let compositor = match n.source {
        #[cfg(target_os = "linux")]
        Punktfunk1Source::Virtual if super::plays_seat_mode() => {
            Some(crate::seats::session_switch::connect_route())
        }
        Punktfunk1Source::Virtual => {
            let game_mode = launch_game_mode_pref(n, hello);
            if game_mode.is_some() {
                tracing::info!(
                    asked = hello.compositor.as_str(),
                    launch = hello.launch.as_deref().unwrap_or("-"),
                    "gamescope compositor for a launch into Game Mode"
                );
            }
            let pref = game_mode.unwrap_or(hello.compositor);
            let own = own_gamescope(n, hello, game_mode);
            Some(
                tokio::task::spawn_blocking(move || resolve_compositor(pref, own, true, true))
                    .await
                    .context("resolve compositor task")??,
            )
        }
        Punktfunk1Source::Synthetic
        | Punktfunk1Source::SyntheticAbr(..)
        | Punktfunk1Source::Software => None,
    };
    // Split the pair: compositor for Welcome/cursor; gamescope route as a value, not process env.
    let gamescope_route = compositor.as_ref().and_then(|(_, r)| r.clone());
    let compositor = compositor.map(|(c, _)| c);
    // The Welcome's pen and touchpad offers read the answer. The connect waits only for a
    // compositor that has never answered: a desktop says yes in about 100 ms, a headless one
    // takes two seconds to say no. One that answered before is asked again behind the connect.
    #[cfg(target_os = "linux")]
    if compositor.is_some_and(|c| pen_reaches(Some(c))) {
        let heard = crate::inject::uinput_reach_heard();
        let asked = tokio::task::spawn_blocking(crate::inject::uinput_reaches);
        if !heard {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), asked).await;
        }
    }
    Ok((compositor, gamescope_route))
}

/// When a virtual-display connect gets a gamescope of its own. Only a launch id that resolves
/// to a command does: an unknown id must not spawn a blank "sleep infinity" gamescope.
/// `launch_kind`, not `resolve_launch`: a plugin command is loopback I/O and this is the async
/// path. A seat profile's bare connect opens its home, which is a launch too. A launch into
/// Game Mode (`game_mode`, [`launch_game_mode_pref`]) never gets one.
fn own_gamescope(
    n: &Negotiation<'_>,
    hello: &Hello,
    game_mode: Option<CompositorPref>,
) -> OwnGamescope {
    if game_mode.is_some() {
        return OwnGamescope::Never;
    }
    let profile = &n.resolved;
    let launch = match hello.launch.as_deref() {
        Some(id) => crate::library::launch_kind(id),
        None => super::opens_big_picture(profile).then_some(AppKind::SteamMode),
    };
    let seat_profile = matches!(profile.os_account, crate::profiles::OsAccount::Seat { .. });
    let dedicated = crate::vdisplay::wants_dedicated_game_session(
        launch.is_some(),
        n.conn.peer_fingerprint(),
        seat_profile,
    );
    OwnGamescope::of(dedicated, launch)
}

/// What a launch into Game Mode asks for: gamescope, which the routing ladder takes over where
/// the box's own session allows, else spawns with Big Picture. The Game Mode tile
/// ([`crate::library::GAME_MODE_ID`]) is such a launch, and so is a title that `steam_starts`
/// says the Steam of the host's Game Mode session starts. `None` for any other launch.
fn game_mode_pref(
    launch: Option<&str>,
    steam_starts: impl FnOnce(&str) -> bool,
) -> Option<CompositorPref> {
    let id = launch?;
    (id == crate::library::GAME_MODE_ID || steam_starts(id)).then_some(CompositorPref::Gamescope)
}

/// [`game_mode_pref`] for this connect. Steam starts a Steam title there while it runs in the
/// host's Game Mode session and no other session is live. A seat profile's title never goes
/// there: a second person never takes the box's own session.
fn launch_game_mode_pref(n: &Negotiation<'_>, hello: &Hello) -> Option<CompositorPref> {
    #[cfg(target_os = "linux")]
    let steam_starts = |id: &str| {
        !matches!(
            n.resolved.os_account,
            crate::profiles::OsAccount::Seat { .. }
        ) && crate::compositor_route::game_mode_takes_steam_titles(true)
            && crate::library::launch_is_steam_title(id)
    };
    #[cfg(not(target_os = "linux"))]
    let steam_starts = |_: &str| {
        let _ = n;
        false
    };
    game_mode_pref(hello.launch.as_deref(), steam_starts)
}

/// The connector a `screen` echo names: the monitor the session mirrors.
fn mirrored(screen: Option<&ScreenEcho>) -> Option<&str> {
    match screen {
        Some(ScreenEcho::Monitor(connector)) => Some(connector.as_str()),
        _ => None,
    }
}

/// What the depth, HDR and chroma rule reads about the client, the source and the operator,
/// kept for the session so a codec change re-runs the handshake's rule for the new codec.
#[derive(Clone)]
pub(super) struct FormatFacts {
    pub(super) video_caps: u8,
    pub(super) client_caps: u8,
    pub(super) compositor: Option<crate::vdisplay::Compositor>,
    pub(super) gamescope_route: Option<crate::vdisplay::GamescopeRoute>,
    /// The session's `PUNKTFUNK_10BIT_SDR_WIDEN` row.
    pub(super) sdr10_widen: bool,
    /// The colours the client asked to get at studio range.
    pub(super) studio_asked: crate::session_plan::StudioAsk,
    /// A joiner's: whether the owner's display shows HDR.
    pub(super) owner_hdr: Option<bool>,
    /// Whether the kept display this session goes back to is lit in HDR, while a game runs on it
    /// ([`crate::session_launch::kept_range`]). The session lights nothing then, as a joiner.
    pub(super) kept_hdr: Option<bool>,
    /// A joiner's: the format of the capture it shares, the ceiling of its own.
    pub(super) owner_format: Option<crate::vdisplay::admission::SampleFormat>,
    /// The monitor the session mirrors, by connector. Its own HDR state bounds the stream's
    /// where the capture composes HDR from any display (macOS).
    pub(super) mirrored: Option<String>,
    /// The rule runs again when the source moves: the session reaches another compositor, or
    /// its content turns HDR or SDR. Only for a client that rebuilds its decoder at an epoch,
    /// on a capture the session does not share.
    pub(super) follows: bool,
    /// The source is the VR driver, which draws SDR or PQ as the buffers it is lent say.
    pub(super) vr: bool,
    /// Whether the source shows HDR content now, where it says ([`Self::follows_content`]).
    /// `Some(false)` streams SDR off a display lit in HDR. `None` streams what it is lit in.
    pub(super) content_hdr: Option<bool>,
}

/// What [`FormatFacts::resolve`] settles: the stream's depth, HDR verdict and chroma, and
/// whether its display is lit in HDR, which holds while the content on it is SDR.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Verdict {
    pub(super) bit_depth: u8,
    pub(super) hdr: bool,
    pub(super) chroma: crate::encode::ChromaFormat,
    pub(super) display_hdr: bool,
}

impl FormatFacts {
    /// `owner` is the display a joiner was admitted onto. A joiner that streams the owner's
    /// monitor itself takes no format from it. `follows` is [`follows_source`].
    /// `mirrored` is the connector of the monitor the session mirrors.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn of(
        hello: &Hello,
        studio_asked: crate::session_plan::StudioAsk,
        compositor: Option<crate::vdisplay::Compositor>,
        gamescope_route: Option<&crate::vdisplay::GamescopeRoute>,
        knobs: &SessionKnobs,
        owner: Option<&crate::vdisplay::admission::LiveDisplay>,
        follows: bool,
        mirrored: Option<&str>,
    ) -> FormatFacts {
        let owner = owner.filter(|d| d.monitor.is_none());
        let owner_format = owner.and_then(|d| d.format);
        // A mirrored monitor is encoded by the capture worker, which ships with this host.
        let studio_asked = match mirrored {
            Some(_) => studio_asked,
            None => studio_asked.on_own_display(),
        };
        FormatFacts {
            video_caps: hello.video_caps,
            client_caps: hello.client_caps,
            compositor,
            gamescope_route: gamescope_route.cloned(),
            sdr10_widen: knobs.sdr10_widen,
            studio_asked: asked_under(owner_format, studio_asked),
            owner_hdr: owner.map(|d| d.hdr),
            kept_hdr: None,
            owner_format,
            mirrored: mirrored.map(str::to_owned),
            follows,
            vr: false,
            content_hdr: None,
        }
    }

    /// The facts of a VR session: its stream starts in SDR and can turn HDR with its game.
    pub(super) fn of_vr(self) -> FormatFacts {
        FormatFacts {
            vr: true,
            content_hdr: Some(false),
            ..self
        }
    }

    /// A source whose row says it names the HDR state of what it shows (gamescope) is followed;
    /// every other source streams what its display is lit in. A capture another session shares
    /// stays in its range: the stream asks before each move
    /// ([`crate::vdisplay::admission::move_format`]).
    pub(super) fn follows_content(&self) -> bool {
        self.follows && self.compositor.is_some_and(|c| c.hdr().follows_content())
    }

    /// The facts of a session that moved to `compositor` on `route`, off any display it went
    /// back to. `content_hdr` is what the new source shows; a gamescope that just started shows
    /// SDR.
    pub(super) fn moved_to(
        &self,
        compositor: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
    ) -> FormatFacts {
        let mut moved = FormatFacts {
            compositor: Some(compositor),
            gamescope_route: route.cloned(),
            kept_hdr: None,
            ..self.clone()
        };
        moved.content_hdr = moved.follows_content().then_some(false);
        moved
    }

    /// What this session streams a shared capture at, or what it misses of it. `resolved` is
    /// [`Self::resolve`]'s answer for `codec`; `None` for a session that shares no capture.
    pub(super) fn joined_format(
        &self,
        codec: crate::encode::Codec,
        encoder: &crate::encode::Resolved,
        resolved: (u8, bool, crate::encode::ChromaFormat),
    ) -> Option<Result<(), crate::vdisplay::admission::FormatGap>> {
        let can = crate::session_plan::sample_format(encoder, self.studio_asked, codec, resolved);
        let joined = crate::vdisplay::admission::joined_format(self.owner_format?, can);
        Some(joined.map(|_| ()))
    }

    /// The colour of this session from the client's Hello and the host's probe answers.
    fn colour_for(
        &self,
        codec: crate::encode::Codec,
        mode: punktfunk_core::Mode,
        probes: &impl crate::session_plan::ColourProbes,
    ) -> (
        crate::session_plan::ColourFacts,
        crate::session_plan::Colour,
    ) {
        use punktfunk_core::quic::{
            CLIENT_CAP_PYROWAVE_ONLY_444, VIDEO_CAP_10BIT, VIDEO_CAP_444, VIDEO_CAP_HDR,
        };
        let asks_444 = self.video_caps & VIDEO_CAP_444 != 0;
        let hevc_420 = asks_444
            && codec == crate::encode::Codec::H265
            && self.client_caps & CLIENT_CAP_PYROWAVE_ONLY_444 != 0;
        if hevc_420 {
            tracing::info!("client decodes 4:4:4 only with PyroWave — HEVC negotiates 4:2:0");
        }
        let facts = crate::session_plan::ColourFacts {
            hdr_asked: self.video_caps & VIDEO_CAP_HDR != 0,
            ten_bit_client: self.video_caps & VIDEO_CAP_10BIT != 0,
            game_hdr_off: false,
            sdr10_widen: Some(self.sdr10_widen),
            lit: self.owner_hdr.or(self.kept_hdr),
            joins: self.owner_hdr.is_some(),
            shared: self.owner_format,
            content_hdr: self.content_hdr,
            advertised: false,
            gpu_picked: true,
            asks_444: asks_444 && !hevc_420,
            size: Some((mode.width, mode.height)),
        };
        let source = || crate::session_plan::ColourSource {
            kind: if self.vr {
                crate::session_plan::SourceKind::Vr
            } else {
                crate::session_plan::SourceKind::Display
            },
            compositor: self.compositor,
            gamescope_route: crate::vdisplay::GamescopeRoute::captured(
                self.gamescope_route.as_ref(),
                self.mirrored.is_some(),
            ),
            mirrored: self.mirrored.clone(),
        };
        let colour = crate::session_plan::colour_with(&facts, source, Some(codec), probes);
        (facts, colour)
    }

    /// The stream's depth, HDR and chroma, at the mode it opens or rebuilds at.
    /// A shared or kept display keeps its range. A source followed for content can stream
    /// SDR from a display lit in HDR. Runs before Welcome and upon a format change.
    pub(super) fn resolve(
        &self,
        codec: crate::encode::Codec,
        encoder: &crate::encode::Resolved,
        mode: punktfunk_core::Mode,
    ) -> Verdict {
        use crate::session_plan::No444;
        let (facts, colour) = self.colour_for(codec, mode, &crate::session_plan::Live(encoder));
        let (bit_depth, session_hdr) = (colour.bit_depth(), colour.hdr);
        tracing::info!(
            bit_depth,
            session_hdr,
            display_hdr = colour.display_hdr,
            content_hdr = ?self.content_hdr,
            host_wants_10bit = colour.host_ten_bit,
            client_supports_10bit = facts.ten_bit_client,
            client_wants_hdr = colour.hdr_wanted,
            capture_supports_hdr = colour.source_hdr,
            sdr10_widen = self.sdr10_widen,
            sdr10_source = colour.sdr10.source,
            sdr10_chain_ok = colour.sdr10.chain_ok,
            codec = ?codec,
            gpu_can_10bit = bit_depth == 10 || colour.sdr10_held,
            client_video_caps = self.video_caps,
            full_range = crate::session_plan::full_range_for(
                encoder,
                self.studio_asked,
                codec,
                session_hdr,
                bit_depth,
            ),
            "encode bit depth"
        );

        if colour.sdr10_held && !session_hdr {
            tracing::info!(
                bit_depth = 8,
                "4:4:4 SDR from an 8-bit desktop held at 8 bits"
            );
        }
        // The client learns the chroma from the Welcome, so it sizes its decoder for 4:2:0 where
        // its 4:4:4 ask is turned down.
        let reason = match colour.no_444 {
            None | Some(No444::Host) => None,
            Some(No444::Codec) => {
                Some("the negotiated codec only carries 4:2:0 — 4:4:4 needs HEVC or PyroWave")
            }
            Some(No444::MacSdr10) => Some("10-bit SDR on macOS stays 4:2:0"),
            Some(No444::Ingest) => Some(
                "this host's encoder backend can't ingest full chroma — 4:4:4 needs direct \
                 NVENC (NVIDIA) or the PyroWave codec",
            ),
            Some(No444::Gpu) => Some("the GPU declined the 4:4:4 encode profile probe"),
            Some(No444::Size) => {
                tracing::warn!(
                    mode = %format_args!("{}x{}", mode.width, mode.height),
                    "PyroWave 4:4:4 at this mode exceeds the rate controller's block-index range — \
                     negotiating 4:2:0"
                );
                None
            }
        };
        if let Some(reason) = reason {
            tracing::info!(reason, "4:4:4 requested but the session negotiates 4:2:0");
        }
        tracing::info!(
            chroma = ?colour.chroma,
            client_supports_444 = facts.asks_444,
            no_444 = ?colour.no_444,
            "encode chroma"
        );

        Verdict {
            bit_depth,
            hdr: session_hdr,
            chroma: colour.chroma,
            display_hdr: colour.display_hdr,
        }
    }
}

/// The range ask of a session on a `shared` capture: limited where the capture is, whatever
/// the client asked. A full-range capture leaves the client's ask, which then refuses it.
fn asked_under(
    shared: Option<crate::vdisplay::admission::SampleFormat>,
    asked: crate::session_plan::StudioAsk,
) -> crate::session_plan::StudioAsk {
    match shared {
        Some(f) if !f.full_range => crate::session_plan::StudioAsk {
            sdr: true,
            hdr: true,
        },
        _ => asked,
    }
}

/// Whether a session's format may move with its source ([`FormatFacts::follows`]): the client
/// rebuilds its decoder at an epoch, and the capture is the session's own.
pub(super) fn follows_source(
    features: &punktfunk_core::quic::v2::features::FeatureSet,
    tenure: &Tenure,
) -> bool {
    features.has(punktfunk_core::quic::v2::registry::FEATURE_FORMAT_EPOCH)
        && !tenure.shares_capture()
}

/// [`FormatFacts::resolve`] off the runtime: its probes may open a tiny encoder. A source that
/// names its content is read first; a gamescope not up yet shows SDR.
async fn negotiate_video_format(
    mut facts: FormatFacts,
    codec: crate::encode::Codec,
    encoder: Arc<crate::encode::Resolved>,
    mode: punktfunk_core::Mode,
) -> Result<Verdict> {
    tokio::task::spawn_blocking(move || {
        if facts.follows_content() {
            facts.content_hdr = Some(crate::vdisplay::hdr_content_now(None));
        }
        facts.resolve(codec, &encoder, mode)
    })
    .await
    .context("video format probe task")
}

/// Whether Hello carried a format at all. Decode maps an absent one to 48 kHz/16-bit, so
/// that pair (or a bare zero) is "nothing asked".
fn audio_format_asked(rate_hz: u32, bits: u8) -> bool {
    use punktfunk_core::audio::{pcm, SAMPLE_RATE_HZ};
    (rate_hz != 0 && rate_hz != SAMPLE_RATE_HZ) || (bits != 0 && bits != pcm::BITS_16)
}

/// Cap on waiting for MTU discovery to reach the datagram a PCM frame needs. A connection
/// starts at 1 200 bytes and climbs one acked probe per round trip.
const PCM_MTU_WAIT: std::time::Duration = std::time::Duration::from_millis(300);
const PCM_MTU_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// True when a PCM frame fits no rung in `now` bytes but one after the datagram has grown
/// by `headroom`.
fn pcm_awaits_mtu(rate_hz: u32, bits: u8, channels: u8, now: usize, headroom: usize) -> bool {
    use punktfunk_core::audio::pcm;
    pcm::frame_us_for(rate_hz, bits, channels, now).is_none()
        && pcm::frame_us_for(rate_hz, bits, channels, now + headroom).is_some()
}

/// The datagram size the PCM frame is sized from. The frame length is a Welcome promise, so
/// a format whose shortest frame fits only a climbed MTU waits for the climb, at most
/// [`PCM_MTU_WAIT`]: 48 kHz/24-bit 7.1 needs 1 165 bytes and a new connection carries 1 161.
/// A format that fits now, or never will, does not wait. quinn raises the MTU only on an
/// acked probe, so the size returned is one the path carried.
async fn pcm_datagram(
    conn: &super::link::SessionLink,
    rate_hz: u32,
    bits: u8,
    channels: u8,
) -> Option<usize> {
    use punktfunk_core::audio::pcm;
    let mut now = conn.max_datagram_size()?;
    // The datagram grows byte for byte with the MTU, up to the discovery ceiling.
    let headroom = punktfunk_core::config::video_datagram_udp_ceiling()
        .saturating_sub(usize::from(conn.current_mtu()));
    if !pcm_awaits_mtu(rate_hz, bits, channels, now, headroom) {
        return Some(now);
    }
    let t0 = std::time::Instant::now();
    while t0.elapsed() < PCM_MTU_WAIT && pcm::frame_us_for(rate_hz, bits, channels, now).is_none() {
        tokio::time::sleep(PCM_MTU_POLL).await;
        now = conn.max_datagram_size()?;
    }
    tracing::debug!(
        waited_ms = t0.elapsed().as_millis() as u64,
        max_datagram = now,
        "audio: waited for MTU discovery to carry the lossless frame"
    );
    Some(now)
}

/// The isolation id of a session that gets planes of its own, held from here to its end, and the
/// rate of the sink its running display holds. Both `None` for any other session. The planes take
/// the same claim, so the sink they capture is the one the Welcome was settled on.
async fn claim_isolation(
    profile: &crate::profiles::Resolved,
    joins: bool,
    compositor: Option<crate::vdisplay::Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> Result<(Option<super::IsolationClaim>, Option<u32>)> {
    #[cfg(target_os = "linux")]
    if !joins && gets_own_planes(compositor, route) {
        let profile = profile.id.clone();
        let claimed = tokio::task::spawn_blocking(move || super::claim_isolation(&profile));
        let (claim, held_rate) = claimed.await.context("isolation claim task")?;
        return Ok((Some(claim), held_rate));
    }
    let _ = (profile, joins, compositor, route);
    Ok((None, None))
}

/// The rate this session's capture can honestly deliver: a held sink's, which its apps render at,
/// else what the device answers.
async fn capture_rate(held_rate: Option<u32>) -> Result<crate::audio::CaptureRate> {
    if let Some(rate_hz) = held_rate {
        return Ok(crate::audio::CaptureRate::Engine(rate_hz));
    }
    tokio::task::spawn_blocking(crate::audio::probe_capture_rate)
        .await
        .context("audio capture-rate probe task")
}

/// Audio plane for Welcome and the channel count it codes: AC-3 / E-AC-3 passthrough when the
/// client's sink asked and [`resolve_bitstream_plane`] holds; else Opus, or lossless PCM when
/// client, operator, and the [`capture_rate`] all allow it. Each in the coupling the client asked
/// for when this host knows it. Async for the blocking rate probe and [`pcm_datagram`].
async fn negotiate_audio_plane(
    n: &Negotiation<'_>,
    hello: &Hello,
    audio_channels: u8,
    held_rate: Option<u32>,
    bitrate_kbps: u32,
) -> Result<(AudioPlane, u8)> {
    // quinn's current value: MTU discovery has not settled at Welcome. Passthrough only needs
    // datagrams to exist; the PCM plane sizes its frame from [`pcm_datagram`] below.
    let max_datagram = n.conn.max_datagram_size();
    let hires_asked = hello.client_caps & punktfunk_core::quic::CLIENT_CAP_AUDIO_HIRES != 0;
    // A format without `CLIENT_CAP_AUDIO_HIRES` is contradictory (toggle vs resolved rate).
    // Ordinary "no capability" is silent; this one is logged because something asked.
    if !hires_asked && audio_format_asked(hello.audio_rate_hz, hello.audio_bits) {
        tracing::warn!(
            requested_rate_hz = hello.audio_rate_hz,
            requested_bits = hello.audio_bits,
            "client sent an audio format but not CLIENT_CAP_AUDIO_HIRES — ignoring it and \
             staying on Opus; the capability and the format must be set together"
        );
    }
    // Anything else is answered as legacy, which is also what an older client's absent byte
    // means.
    let layout = match punktfunk_core::audio::AudioLayout::from_wire(hello.audio_layout) {
        Some(layout) => layout,
        None => {
            tracing::info!(
                requested = hello.audio_layout,
                "audio layout unknown to this host — encoding legacy"
            );
            punktfunk_core::audio::AudioLayout::Legacy
        }
    };
    // Before the probe: a passthrough session never runs the lossless plane.
    if let Some((plane, channels)) = resolve_bitstream_plane(
        hello.audio_bitstreams,
        audio_channels,
        bitrate_kbps,
        max_datagram,
    ) {
        if hires_asked {
            tracing::info!("the client asked for hi-res audio and passthrough — passthrough wins");
        }
        return Ok((AudioPlane { layout, ..plane }, channels));
    }
    let hires_allowed = pf_host_config::config().audio_hires;
    // Honest capture rate, asked of the device (both backends resample without error).
    // Blocking on Windows, so spawn_blocking. Short-circuit on `hires_asked` first — the
    // operator gate is default-on, so that bit is the only thing sparing ordinary sessions
    // an endpoint enumeration. `Unknown` is correct when we did not ask.
    let capture_rate = if hires_asked && hires_allowed {
        capture_rate(held_rate).await?
    } else {
        crate::audio::CaptureRate::Unknown
    };
    let max_datagram = if hires_asked && hires_allowed {
        pcm_datagram(
            n.conn,
            hello.audio_rate_hz,
            hello.audio_bits,
            audio_channels,
        )
        .await
    } else {
        max_datagram
    };
    let plane = resolve_audio_plane(
        hires_asked,
        hires_allowed,
        hello.audio_rate_hz,
        hello.audio_bits,
        audio_channels,
        capture_rate,
        bitrate_kbps,
        max_datagram,
        pcm_parts(n),
    );
    Ok((AudioPlane { layout, ..plane }, audio_channels))
}

/// Whether this session may send a PCM frame as `0xD5` parts: native plane only (the browser
/// plane leaves `datagram_space` as `None`) and the client joins them.
fn pcm_parts(n: &Negotiation<'_>) -> bool {
    !n.conn.is_web()
        && n.first
            .features
            .has(punktfunk_core::quic::v2::registry::FEATURE_PCM_PARTS)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use punktfunk_core::audio::pcm;

    /// The software source offers H.264 alone even when the host's GPU advertises HEVC and AV1,
    /// except for VR sessions which stream from the headset driver.
    #[test]
    fn software_source_offers_h264_even_when_gpu_advertises_av1_and_hevc() {
        use punktfunk_core::quic::{CODEC_AV1, CODEC_H264, CODEC_HEVC};
        let gpu_all = CODEC_AV1 | CODEC_HEVC | CODEC_H264;
        assert_eq!(
            offered_codecs(Punktfunk1Source::Software, false, false, gpu_all),
            CODEC_H264
        );
        assert_eq!(
            offered_codecs(
                Punktfunk1Source::Software,
                false,
                false,
                CODEC_AV1 | CODEC_HEVC
            ),
            CODEC_H264
        );
        assert_eq!(
            offered_codecs(Punktfunk1Source::Software, false, true, gpu_all),
            gpu_all
        );
        assert_eq!(
            offered_codecs(Punktfunk1Source::Virtual, false, false, gpu_all),
            gpu_all
        );
        assert_eq!(
            offered_codecs(Punktfunk1Source::Virtual, true, false, 0),
            CODEC_H264
        );
        assert_eq!(
            offered_codecs(Punktfunk1Source::Synthetic, false, false, 0),
            CODEC_H264
        );
        let mut hello = hello_at(punktfunk_core::Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        });
        hello.video_codecs = gpu_all;
        hello.preferred_codec = CodecPreference::Known(crate::encode::Codec::Av1);
        let picked = pick_codec(
            &hello,
            offered_codecs(Punktfunk1Source::Software, false, false, gpu_all),
            0,
        )
        .unwrap();
        assert_eq!(picked, crate::encode::Codec::H264);
    }

    /// A stopped session's wait ends when its row leaves the live set, and at the cap when it
    /// never does. The test sets the cap: a minute where the release has to win, 50 ms where
    /// nothing leaves.
    #[tokio::test]
    async fn a_release_ends_the_wait_and_the_cap_ends_a_stuck_one() {
        use crate::vdisplay::admission::{all_gone, register};
        let ms = std::time::Duration::from_millis;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let stops = std::slice::from_ref(&stop);
        // A joiner reads the oldest row at any mode, so the rows live under the registry lock.
        let _registry = crate::session_status::tests::REGISTRY.lock().await;
        let row = || {
            register(
                None,
                (1, 1, 1),
                stop.clone(),
                "a test".into(),
                Default::default(),
                None,
            )
        };

        let leaves = row();
        let leaving = tokio::spawn(async move {
            tokio::time::sleep(ms(20)).await;
            drop(leaves);
        });
        let (asked, cap) = (std::time::Instant::now(), ms(60_000));
        wait_released_within(stops, cap).await;
        assert!(
            all_gone(stops) && asked.elapsed() < cap,
            "the release ends it"
        );
        leaving.await.unwrap();

        let stays = row();
        let (asked, cap) = (std::time::Instant::now(), ms(50));
        wait_released_within(stops, cap).await;
        assert!(
            !all_gone(stops) && asked.elapsed() >= cap,
            "the cap ends it"
        );
        drop(stays);
    }

    /// A session keeps the fraction it asked for where its own display runs it, and loses one
    /// that names another rate. A whole-hertz backend, a shared display and a Windows host
    /// answer whole hertz.
    #[test]
    fn a_session_streams_at_a_rate_the_host_delivers() {
        use crate::vdisplay::Compositor::{Hyprland, Kwin, Mutter, Niri, Umbriel, Wlroots};
        let asked = punktfunk_core::Mode::exact(1920, 1080, 59_940);
        let whole = punktfunk_core::Mode::exact(1920, 1080, 60_000);
        assert_eq!(deliverable_rate(asked, true), asked);
        assert_eq!(deliverable_rate(asked, false), whole);
        // A cap moved 120 Hz down to 60: 119.88 is no fraction of that.
        let mut capped = punktfunk_core::Mode::exact(1920, 1080, 119_880);
        capped.refresh_hz = 60;
        assert_eq!(deliverable_rate(capped, true), whole);
        assert_eq!(deliverable_rate(whole, true), whole);

        for c in [Wlroots, Hyprland, Mutter, Kwin, Niri, Umbriel] {
            assert!(runs_exact_rate(Some(c), false), "{c:?}");
            assert!(!runs_exact_rate(Some(c), true), "{c:?} shared");
        }
        assert!(runs_exact_rate(None, false));
    }

    /// The Welcome on a whole-hertz compositor says whole hertz, and the session still knows the
    /// fraction its client stated. A session on another's display, and one whose cap moved the
    /// whole rate, know none.
    #[test]
    fn a_session_keeps_the_rate_its_client_stated() {
        use punktfunk_core::{video_fit::VideoFit, Mode};
        let settle = |mut mode: Mode, tenure: Tenure, exact| {
            let codec = crate::encode::Codec::H265;
            let intent = settle_intent(&mut mode, None, &tenure, codec, exact);
            assert_eq!(intent.mode(), mode, "the Welcome's mode runs");
            (mode, intent.moved_to(true).mode())
        };
        let own = || Tenure::of(None, false);
        let ntsc = Mode::exact(1920, 1080, 59_940);
        let whole = Mode::exact(1920, 1080, 60_000);
        assert_eq!(settle(ntsc, own(), false), (whole, ntsc));
        assert_eq!(settle(ntsc, own(), true), (ntsc, ntsc));
        assert_eq!(settle(whole, own(), false), (whole, whole));
        let mut capped = Mode::exact(1920, 1080, 119_880);
        capped.refresh_hz = 60;
        assert_eq!(settle(capped, own(), false), (whole, whole));
        let joiner = Tenure::of(Some((VideoFit::Fit, (1280, 720))), false);
        assert_eq!(settle(ntsc, joiner, false), (whole, whole));
        assert_eq!(settle(ntsc, Tenure::of(None, true), false), (whole, whole));
    }

    /// A capped VR stream runs at a panel rate, or one over 2 to 4, that rounds to the cap or less.
    /// A cap that took nothing away, or that no such rate fits, leaves the mode as it is.
    #[test]
    fn a_capped_vr_stream_runs_at_a_rate_the_panel_shows_evenly() {
        use punktfunk_core::Mode;
        let asked = Mode::exact(4000, 2040, 119_880);
        let under = |cap: u32, rates: &[u32]| {
            let mut mode = asked;
            mode.refresh_hz = asked.refresh_hz.min(cap);
            let granted = even_vr_rate(mode, asked.refresh_hz, rates);
            assert!(granted.refresh_hz <= cap, "over the cap of {cap}");
            assert_eq!((granted.width, granted.height), (4000, 2040));
            granted.millihz()
        };
        let both = [119_880, 89_910];
        for (cap, granted) in [
            (144, 119_880),
            (120, 119_880),
            (119, 89_910),
            (100, 89_910),
            (90, 89_910),
            (89, 59_940),
            (72, 59_940),
            (60, 59_940),
            (59, 44_955),
            (45, 44_955),
            (44, 39_960),
            (30, 29_970),
            (22, 22_477),
            // None fits.
            (21, 21_000),
        ] {
            assert_eq!(under(cap, &both), granted, "a cap of {cap}");
            assert_eq!(under(cap, &[89_910, 119_880]), granted, "in any order");
        }
        assert_eq!(under(90, &[]), 90_000, "a headset that lists no rate");
        assert_eq!(under(90, &[119_880]), 59_940, "the panel stays at 120 Hz");
        assert_eq!(under(60, &[119_880]), 59_940);
        assert_eq!(under(29, &[119_880]), 29_000);
        assert_eq!(under(90, &[400]), 90_000, "a rate of no hertz is none");
        assert_eq!(under(120, &[120_000]), 119_880, "as asked, listed or not");
    }

    /// A Mac forwards the pointer to a client that asked, a mirror or a joiner too, and only
    /// while the system hands out the pointer's image.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_offers_the_pointer_only_when_it_can_leave_it_out() {
        let encoder = crate::encode::resolve();
        let asks = punktfunk_core::quic::CLIENT_CAP_CURSOR;
        let offer = |caps, worker| {
            cursor_forward(
                caps,
                None,
                crate::encode::Codec::H265,
                8,
                false,
                worker,
                &encoder,
            )
        };
        assert!(!offer(0, false), "a client that did not ask");
        let readable = pf_capture::pointer_image_readable();
        assert_eq!(offer(asks, false), readable);
        assert_eq!(offer(asks, true), readable, "a mirror's stream is its own");
    }

    /// A rate stored for PyroWave reads as Automatic once the host lands on HEVC: the session
    /// resolves the host's default, and every later `== 0` test (the governor, a rebuild's
    /// re-resolve) sees Automatic, as the client does.
    #[test]
    fn a_pyrowave_rate_on_an_hevc_session_is_automatic() {
        use punktfunk_core::quic::{CODEC_HEVC, CODEC_PYROWAVE};
        let mut hello = Hello {
            bitrate_kbps: 80_000,
            video_codecs: CODEC_HEVC | CODEC_PYROWAVE,
            preferred_codec: CodecPreference::Known(crate::encode::Codec::PyroWave),
            ..hello_at(mode(1920, 1080, 60))
        };
        let mut on_pyrowave = hello.clone();
        settle_bitrate(&mut on_pyrowave, crate::encode::Codec::PyroWave);
        assert_eq!(on_pyrowave.bitrate_kbps, 80_000, "Fixed stays Fixed");
        settle_bitrate(&mut hello, crate::encode::Codec::H265);
        assert_eq!(hello.bitrate_kbps, 0);
        let picture = Intent::of(hello.mode, None).picture();
        assert_eq!(
            resolve_bitrate_kbps_for(
                crate::encode::Codec::H265,
                hello.bitrate_kbps,
                &picture,
                crate::encode::ChromaFormat::Yuv420,
                8,
                session_pyrowave_bpp(0),
                None,
            ),
            20_000
        );
    }

    pub(in crate::native) fn mode(
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> punktfunk_core::Mode {
        punktfunk_core::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        }
    }

    /// A client's `Hello` for `mode`, at Automatic, offering HEVC alone.
    pub(in crate::native) fn hello_at(mode: punktfunk_core::Mode) -> Hello {
        use punktfunk_core::config::{CompositorPref, GamepadPref};
        Hello {
            mode,
            compositor: CompositorPref::Auto,
            gamepad: GamepadPref::Auto,
            bitrate_kbps: 0,
            name: None,
            launch: None,
            video_caps: 0,
            audio_channels: 2,
            video_codecs: punktfunk_core::quic::CODEC_HEVC,
            preferred_codec: CodecPreference::Known(crate::encode::Codec::H265),
            display_hdr: None,
            client_caps: 0,
            max_shard_payload: 0,
            audio_rate_hz: punktfunk_core::audio::SAMPLE_RATE_HZ,
            audio_bits: pcm::BITS_16,
            audio_layout: 0,
            video_fit: 0,
            audio_bitstreams: 0,
        }
    }

    /// The terms of an HEVC session on Mutter for `hello`: 8-bit SDR 4:2:0, a display of its
    /// own, no view and no mirror. A test sets the fields it exercises.
    pub(in crate::native) fn terms_for(
        hello: Hello,
        encoder: Arc<crate::encode::Resolved>,
    ) -> SessionTerms {
        SessionTerms {
            intent: Intent::of(hello.mode, None),
            hello,
            codec: crate::encode::Codec::H265,
            tenure: Tenure::of(None, false),
            joined: None,
            compositor: Some(crate::vdisplay::Compositor::Mutter),
            gamescope_route: None,
            encoder,
            gamepad: GamepadPref::Auto,
            audio_channels: 2,
            verdict: Verdict {
                bit_depth: 8,
                hdr: false,
                chroma: crate::encode::ChromaFormat::Yuv420,
                display_hdr: false,
            },
            kept_hdr: None,
            studio_asked: Default::default(),
            pyrowave_bpp: 1.6,
            pyrowave_max_kbps: None,
            min_qp: Default::default(),
            slices: 1,
            bitrate_kbps: 20_000,
            shard_payload: 1200,
            chacha: false,
            audio_plane: AudioPlane::opus(),
            caps: LiveCaps::default(),
            follows_caps: false,
            host_decides: false,
            audio_kbps: 0,
            screen: None,
            wanted: None,
            topology: None,
            role: None,
            display_mm: None,
            monitor_mm: None,
        }
    }

    /// The display a joiner was admitted onto: Mutter's, lit in SDR, its format not known.
    pub(in crate::native) fn live_display() -> crate::vdisplay::admission::LiveDisplay {
        crate::vdisplay::admission::LiveDisplay {
            compositor: Some(crate::vdisplay::Compositor::Mutter),
            route: None,
            isolation: None,
            audio_sink: Arc::default(),
            hdr: false,
            format: None,
            monitor: None,
        }
    }

    /// A view is kept only as a size a mode could be, inside the mode and smaller on one axis.
    #[test]
    fn a_view_is_kept_only_inside_its_mode() {
        use crate::encode::Codec::{PyroWave, H265};
        let at_1_5x = mode(2048, 1152, 120);
        let own = Tenure::of(None, false);
        let view_at = |view, mode, codec| Intent::at_hello(mode, view, &own, codec).view();
        let kept = |view, codec| view_at(Some(view), at_1_5x, codec);
        assert_eq!(kept((1366, 768), H265), Some((1366, 768)), "fine");
        assert_eq!(
            kept((2048, 768), H265),
            Some((2048, 768)),
            "smaller on one axis"
        );
        assert_eq!(kept((2048, 1152), H265), None, "equal: the mode");
        assert_eq!(kept((2560, 1440), H265), None, "too large");
        assert_eq!(kept((1366, 1440), H265), None, "too large on one axis");
        assert_eq!(kept((1367, 768), H265), None, "odd");
        assert_eq!(kept((0, 768), H265), None, "zero");
        assert_eq!(kept((120, 100), PyroWave), None, "under the codec's floor");
        assert_eq!(view_at(None, at_1_5x, H265), None);
    }

    /// A joiner frames for its own view at its fit, whatever view the client also named; any
    /// other session for its view at Fit, or not at all.
    #[test]
    fn a_joiner_frames_for_its_view_and_a_viewer_at_fit() {
        use crate::encode::Codec::H265;
        use punktfunk_core::video_fit::VideoFit;
        let crop = VideoFit::from_wire(VideoFit::Crop.wire());
        let hd = mode(1920, 1080, 60);
        let framing = |view, tenure| Intent::at_hello(hd, view, &tenure, H265).framing();
        let joiner = Tenure::of(Some((crop, (1280, 720))), false);
        assert_eq!(
            framing(Some((1024, 576)), joiner),
            Some((VideoFit::Crop, (1280, 720)))
        );
        let own = Tenure::of(None, false);
        assert_eq!(
            framing(Some((1366, 768)), own),
            Some((VideoFit::Fit, (1366, 768)))
        );
        assert_eq!(framing(None, own), None);
    }

    /// Where a Welcome's session streams: a display of its own, one capped by the operator to a
    /// mode, a display another session runs at its mode, or a host monitor.
    #[derive(Clone, Copy, Debug)]
    pub(in crate::native) enum Welcomed {
        Own,
        Capped(punktfunk_core::Mode),
        Joiner(punktfunk_core::Mode),
        Mirror,
    }

    /// The Welcome's mode, rate and `ServerHello` picture for a client that asked `asked` at
    /// `view` and `kbps`, through `negotiate`'s steps in its order on a mutter host. The cap
    /// and the join enter as the mode they leave; PyroWave runs at 1.6 bits per pixel.
    pub(in crate::native) fn welcomed(
        asked: punktfunk_core::Mode,
        view: Option<(u32, u32)>,
        codec: crate::encode::Codec,
        kbps: u32,
        at: Welcomed,
    ) -> (punktfunk_core::Mode, u32, Option<(u32, u32)>) {
        let mut mode = asked;
        if let Welcomed::Capped(cap) = at {
            (mode.width, mode.height, mode.refresh_hz) = (cap.width, cap.height, cap.refresh_hz);
        }
        let asked = Intent::at_hello(mode, view, &Tenure::of(None, false), codec);
        let joined = match at {
            Welcomed::Joiner(owner) => {
                let shown = asked.view().unwrap_or((mode.width, mode.height));
                (mode.width, mode.height, mode.refresh_hz) =
                    (owner.width, owner.height, owner.refresh_hz);
                Some((punktfunk_core::video_fit::VideoFit::Fit, shown))
            }
            _ => None,
        };
        let tenure = Tenure::of(joined, matches!(at, Welcomed::Mirror));
        let exact = runs_exact_rate(
            Some(crate::vdisplay::Compositor::Mutter),
            tenure.shares_capture(),
        );
        let intent = settle_intent(&mut mode, asked.view(), &tenure, codec, exact);
        let kbps = resolve_bitrate_kbps_for(
            codec,
            kbps,
            &intent.picture(),
            crate::encode::ChromaFormat::Yuv420,
            8,
            session_pyrowave_bpp(160),
            None,
        );
        (mode, kbps, intent.picture().wire(mode))
    }

    /// One Hello and the Welcome it gets.
    struct WelcomeRow {
        name: &'static str,
        asked: punktfunk_core::Mode,
        view: Option<(u32, u32)>,
        codec: crate::encode::Codec,
        kbps: u32,
        at: Welcomed,
        welcome: (punktfunk_core::Mode, u32, Option<(u32, u32)>),
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn welcome_rows() -> Vec<WelcomeRow> {
        use crate::encode::Codec::{PyroWave, H265};
        use crate::native::tests::Verdict::Wanted;
        let (hd, qhd, uhd) = (mode(1920, 1080, 60), mode(2560, 1440, 60), mode(3840, 2160, 60));
        let row = |name, asked, view, codec, kbps, at, welcome, verdict| WelcomeRow {
            name,
            asked,
            view,
            codec,
            kbps,
            at,
            welcome,
            verdict,
        };
        let exact = punktfunk_core::Mode::exact(1920, 1080, 59_940);
        vec![
            row("HEVC Automatic: the host's default", hd, None, H265, 0, Welcomed::Own,
                (hd, 20_000, None), Wanted),
            row("HEVC Automatic with a view: not priced by size, told the view", uhd,
                Some((1920, 1080)), H265, 0, Welcomed::Own, (uhd, 20_000, Some((1920, 1080))),
                Wanted),
            row("HEVC at a fixed rate: the rate stands", uhd, Some((1920, 1080)), H265, 50_000,
                Welcomed::Own, (uhd, 50_000, Some((1920, 1080))), Wanted),
            row("PyroWave at the mode", hd, None, PyroWave, 0, Welcomed::Own,
                (hd, 199_065, None), Wanted),
            row("PyroWave priced and told at its view", uhd, Some((1920, 1080)), PyroWave, 0,
                Welcomed::Own, (uhd, 199_065, Some((1920, 1080))), Wanted),
            row("PyroWave Fixed: the pin at the view, the client's number ignored", uhd,
                Some((1920, 1080)), PyroWave, 80_000, Welcomed::Own,
                (uhd, 199_065, Some((1920, 1080))), Wanted),
            row("a view the mode's size: the mode", hd, Some((1920, 1080)), PyroWave, 0,
                Welcomed::Own, (hd, 199_065, None), Wanted),
            row("a view larger than the mode: the mode", hd, Some((2560, 1440)), PyroWave, 0,
                Welcomed::Own, (hd, 199_065, None), Wanted),
            row("a fraction on a display of its own stays", exact, None, H265, 0, Welcomed::Own,
                (exact, 20_000, None), Wanted),
            row("a joiner asking less: the owner's mode, priced and told at its ask",
                mode(1280, 720, 120), None, PyroWave, 0, Welcomed::Joiner(hd),
                (hd, 88_473, Some((1280, 720))), Wanted),
            row("a joiner with a view: the owner's mode at that view", uhd, Some((1920, 1080)),
                PyroWave, 0, Welcomed::Joiner(qhd), (qhd, 199_065, Some((1920, 1080))), Wanted),
            row("a joiner at the owner's size: the mode, whole hertz", exact, None, PyroWave, 0,
                Welcomed::Joiner(hd), (hd, 199_065, None), Wanted),
            row("a joiner asking more than the owner runs: priced and told at the mode its fit \
                 encodes", uhd, None, PyroWave, 0, Welcomed::Joiner(hd), (hd, 199_065, None),
                Wanted),
            row("an HEVC joiner asking more: the default, told the mode", uhd, None, H265, 0,
                Welcomed::Joiner(hd), (hd, 20_000, None), Wanted),
            row("a mirror: its view dropped, priced and told at the mode", hd,
                Some((1280, 720)), PyroWave, 0, Welcomed::Mirror, (hd, 199_065, None), Wanted),
            row("a cap keeps a view inside the capped mode", mode(3840, 2160, 120),
                Some((1920, 1080)), PyroWave, 0, Welcomed::Capped(qhd),
                (qhd, 199_065, Some((1920, 1080))), Wanted),
            row("a cap to the view's size: the mode", uhd, Some((1920, 1080)), PyroWave, 0,
                Welcomed::Capped(hd), (hd, 199_065, None), Wanted),
            row("a cap under the view: the capped mode", uhd, Some((1920, 1080)), PyroWave, 0,
                Welcomed::Capped(mode(1280, 720, 60)), (mode(1280, 720, 60), 88_473, None),
                Wanted),
        ]
    }

    /// The Welcome's mode, rate and picture for each Hello shape: HEVC and PyroWave, with and
    /// without a view, as a joiner, as a mirror and under a cap.
    #[test]
    fn geometry_rows() {
        use crate::encode::Codec::PyroWave;
        // A host built without the PyroWave encoder takes no PyroWave size, nor its view.
        let pyrowave = crate::encode::validate_dimensions(PyroWave, 1920, 1080).is_ok();
        for r in welcome_rows() {
            if r.codec == PyroWave && !pyrowave {
                continue;
            }
            let got = welcomed(r.asked, r.view, r.codec, r.kbps, r.at);
            assert_eq!(got, r.welcome, "{} ({:?}, {:?})", r.name, r.at, r.verdict);
        }
    }

    /// Whether a client with `video_caps` asks HDR of a display `lit` as given.
    fn hdr_asked(video_caps: u8, lit: Option<bool>) -> bool {
        let asked = video_caps & punktfunk_core::quic::VIDEO_CAP_HDR != 0;
        crate::session_plan::hdr_asked(asked, lit)
    }

    /// A joiner's colour is the owner display's: an SDR display asks no HDR of an HDR client,
    /// an HDR one keeps an HDR client's ask, and a client that can't ask HDR of it is refused.
    /// The verdict stands in for a GPU and capture that allow whatever is asked.
    #[test]
    fn a_joiner_takes_the_owners_colour_or_is_refused() {
        use crate::vdisplay::admission::joined_hdr;
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_HDR};
        let hdr_client = VIDEO_CAP_10BIT | VIDEO_CAP_HDR;
        let join = |caps, owner| joined_hdr(owner, hdr_asked(caps, Some(owner)));
        assert_eq!(
            join(hdr_client, false),
            Some(false),
            "SDR display, HDR client"
        );
        assert_eq!(
            join(hdr_client, true),
            Some(true),
            "HDR display, HDR client"
        );
        assert_eq!(join(VIDEO_CAP_10BIT, true), None, "HDR display, SDR client");
        assert!(hdr_asked(hdr_client, None), "not a joiner: its own ask");
    }

    /// What each fact does to a 10-bit HDR client's HEVC stream, on a host whose capture and
    /// encoder can do HDR: depth, HDR, and how its display is lit.
    #[test]
    fn each_fact_settles_depth_hdr_and_the_display() {
        use crate::encode::Codec::{H264, H265};
        use crate::vdisplay::admission::SampleFormat;
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_HDR};
        let encoder = crate::encode::resolve();
        #[cfg(target_os = "macos")]
        let own = Some(crate::vdisplay::Compositor::MacOs);
        #[cfg(not(target_os = "macos"))]
        let own = None;
        if !crate::capture::capturer_supports_hdr_for(own, None, &encoder)
            || !encoder.can_encode_10bit(H265)
        {
            return;
        }
        let hello = Hello {
            video_caps: VIDEO_CAP_10BIT | VIDEO_CAP_HDR,
            ..hello_at(mode(1920, 1080, 60))
        };
        let knobs = SessionKnobs {
            sdr10_widen: false,
            ..SessionKnobs::read()
        };
        let base = FormatFacts::of(
            &hello,
            Default::default(),
            own,
            None,
            &knobs,
            None,
            true,
            None,
        );
        let shared = |bit_depth, hdr| {
            Some(SampleFormat {
                bit_depth,
                chroma_444: false,
                full_range: true,
                hdr,
            })
        };
        // An SDR stream has 10 bits where the capturer composes them, or where it widens.
        let sdr10 = if crate::capture::capturer_delivers_sdr10_for(own, None) {
            10
        } else {
            8
        };
        let widens = if encoder.carries_sdr10(H265) { 10 } else { 8 };
        type Tweak<'a> = &'a dyn Fn(&mut FormatFacts);
        let rows: [(&str, Tweak, (u8, bool, bool)); 14] = [
            ("as asked", &|_| (), (10, true, true)),
            ("no caps", &|f| f.video_caps = 0, (8, false, false)),
            (
                "HDR in 8 bits",
                &|f| f.video_caps = VIDEO_CAP_HDR,
                (8, false, false),
            ),
            (
                "no HDR ask",
                &|f| f.video_caps = VIDEO_CAP_10BIT,
                (sdr10, false, false),
            ),
            (
                "no HDR ask, widened",
                &|f| (f.video_caps, f.sdr10_widen) = (VIDEO_CAP_10BIT, true),
                (widens, false, false),
            ),
            (
                "SDR content",
                &|f| f.content_hdr = Some(false),
                (sdr10, false, true),
            ),
            (
                "HDR content",
                &|f| f.content_hdr = Some(true),
                (10, true, true),
            ),
            (
                "a kept SDR display",
                &|f| f.kept_hdr = Some(false),
                (sdr10, false, false),
            ),
            (
                "a kept HDR display",
                &|f| f.kept_hdr = Some(true),
                (10, true, true),
            ),
            (
                "joins an HDR display",
                &|f| f.owner_hdr = Some(true),
                (10, true, true),
            ),
            (
                "joins an 8-bit capture",
                &|f| (f.owner_hdr, f.owner_format) = (Some(true), shared(8, false)),
                (8, false, true),
            ),
            (
                "joins a PQ capture",
                &|f| (f.owner_hdr, f.owner_format) = (Some(true), shared(10, true)),
                (10, true, true),
            ),
            // No monitor has this name, which macOS reads as one in SDR.
            (
                "mirrors a monitor",
                &|f| f.mirrored = Some("none".into()),
                match cfg!(target_os = "macos") {
                    true => (sdr10, false, false),
                    false => (10, true, true),
                },
            ),
            (
                "a VR source",
                &|f| *f = f.clone().of_vr(),
                (sdr10, false, true),
            ),
        ];
        for (name, tweak, want) in rows {
            let mut facts = base.clone();
            tweak(&mut facts);
            let v = facts.resolve(H265, &encoder, hello.mode);
            assert_eq!((v.bit_depth, v.hdr, v.display_hdr), want, "{name}");
            let v = facts.resolve(H264, &encoder, hello.mode);
            let lit = facts.owner_hdr.or(facts.kept_hdr).unwrap_or(false);
            assert_eq!(
                (v.bit_depth, v.hdr, v.display_hdr),
                (8, false, lit),
                "H.264, {name}"
            );
        }
    }

    #[test]
    fn a_pyrowave_only_444_hello_negotiates_safe_chroma() {
        use crate::encode::Codec::{PyroWave, H265};
        use crate::session_plan::{tests::FakeHost, Sdr10};
        use punktfunk_core::quic::{
            CLIENT_CAP_PYROWAVE_ONLY_444, CODEC_HEVC, CODEC_PYROWAVE, VIDEO_CAP_10BIT,
            VIDEO_CAP_444, VIDEO_CAP_HDR,
        };
        let host = FakeHost {
            ten_bit: true,
            display_hdr: true,
            sdr10: Sdr10 {
                source: false,
                chain_ok: false,
            },
            backs_advert: true,
            encodes_10bit: (true, true),
            monitor: None,
            chroma_444: true,
            ingests_444: true,
            encodes_444: (true, true),
            pyrowave_fits_444: true,
        };
        let knobs = SessionKnobs::read();
        for hdr in [false, true] {
            for (client_caps, asks_444) in [
                (0, true),
                (0x42, true),
                (CLIENT_CAP_PYROWAVE_ONLY_444, true),
                (CLIENT_CAP_PYROWAVE_ONLY_444, false),
            ] {
                let hello = Hello {
                    video_codecs: CODEC_HEVC | CODEC_PYROWAVE,
                    preferred_codec: CodecPreference::Known(PyroWave),
                    video_caps: (if hdr {
                        VIDEO_CAP_10BIT | VIDEO_CAP_HDR
                    } else {
                        0
                    }) | if asks_444 { VIDEO_CAP_444 } else { 0 },
                    client_caps,
                    ..hello_at(mode(1920, 1080, 60))
                };
                let facts = FormatFacts::of(
                    &hello,
                    Default::default(),
                    None,
                    None,
                    &knobs,
                    None,
                    false,
                    None,
                );
                for (host_codecs, expected_codec) in
                    [(CODEC_HEVC | CODEC_PYROWAVE, PyroWave), (CODEC_HEVC, H265)]
                {
                    let codec = pick_codec(&hello, host_codecs, 0).unwrap();
                    assert_eq!(codec, expected_codec);
                    let (_, colour) = facts.colour_for(codec, hello.mode, &host);
                    let want_444 = asks_444
                        && (codec == PyroWave || client_caps & CLIENT_CAP_PYROWAVE_ONLY_444 == 0);
                    assert_eq!(
                        colour.chroma.is_444(),
                        want_444,
                        "{hdr} {client_caps:#x} {codec:?}"
                    );
                    assert_eq!(colour.hdr, hdr);
                    assert_eq!(colour.bit_depth(), if hdr { 10 } else { 8 });
                }
            }
        }
    }

    /// A host that offers no codec names its missing encoder to the client.
    #[test]
    fn a_host_with_no_codec_names_the_missing_encoder() {
        let hello = hello_at(mode(1920, 1080, 60));
        let refused = pick_codec(&hello, 0, 0).expect_err("no codec to pick");
        let said = crate::native::setup_failed_sentence(&refused).expect("it has words");
        assert_eq!(said.id, "close_gpu_no_encoder");
    }

    /// The guess at a connect's GPU is gamescope's only where the connect starts a gamescope: one
    /// of its own, or the one that replaces the Game Mode the box shows.
    #[test]
    fn the_guessed_gpu_is_gamescope_s_only_where_the_connect_starts_one() {
        use OwnGamescope::{Always, Never, NotWithSteam};
        let unasked = |_| -> bool { panic!("asked whether Game Mode is replaced") };
        assert!(!guess_starts_gamescope(false, Never, unasked), "no display");
        assert!(guess_starts_gamescope(true, Always, unasked));
        for own in [Never, NotWithSteam] {
            for replaces in [false, true] {
                let answer = |asked| {
                    assert_eq!(asked, own);
                    replaces
                };
                assert_eq!(guess_starts_gamescope(true, own, answer), replaces);
            }
        }
    }

    /// The GPU of the session's route encodes only a codec it has. Without it the GPU that
    /// offered the codec keeps encoding.
    #[test]
    fn the_route_s_gpu_encodes_only_a_codec_it_has() {
        use crate::encode::Codec::{Av1, H265};
        use punktfunk_core::quic::{CODEC_H264, CODEC_HEVC};
        assert!(route_gpu_encodes(H265, CODEC_HEVC | CODEC_H264));
        assert!(!route_gpu_encodes(Av1, CODEC_HEVC | CODEC_H264));
        assert!(!route_gpu_encodes(H265, 0), "no encoder at all");
    }

    /// A client that stored a rate for PyroWave and was offered that codec.
    fn on_pyrowave() -> Hello {
        use punktfunk_core::quic::{CODEC_HEVC, CODEC_PYROWAVE};
        Hello {
            bitrate_kbps: 80_000,
            video_codecs: CODEC_HEVC | CODEC_PYROWAVE,
            preferred_codec: CodecPreference::Known(crate::encode::Codec::PyroWave),
            ..hello_at(mode(1920, 1080, 60))
        }
    }

    /// The codec picked from the first GPU's offer stays where the settled screen's GPU has it,
    /// with the rate. Where it lacks it, the codec is picked again from that GPU's offer, and a
    /// rate stored for the codec that went is Automatic.
    #[test]
    fn a_screen_on_another_gpu_gets_a_codec_that_gpu_has() {
        use crate::encode::Codec::{PyroWave, H265};
        use punktfunk_core::quic::{CODEC_HEVC, CODEC_PYROWAVE};
        for (offered, codec, kbps) in [
            (CODEC_HEVC | CODEC_PYROWAVE, PyroWave, 80_000),
            (CODEC_HEVC, H265, 0),
        ] {
            let mut hello = on_pyrowave();
            let fits = |checked, width, height| {
                assert_eq!((checked, width, height), (codec, 1920, 1080));
                Ok(())
            };
            let picked = codec_on_screen_gpu(&mut hello, PyroWave, offered, 0, fits).unwrap();
            assert_eq!((picked, hello.bitrate_kbps), (codec, kbps));
        }
    }

    /// A screen whose GPU shares no codec with the client refuses the connect, before any size
    /// check: in words where that GPU has no encoder, else with the client's own for a setup
    /// that failed.
    #[test]
    fn a_screen_whose_gpu_shares_no_codec_refuses_the_connect() {
        use crate::encode::Codec::PyroWave;
        use crate::native::setup_failed_sentence;
        for (offered, words) in [
            (0, Some("close_gpu_no_encoder")),
            (punktfunk_core::quic::CODEC_AV1, None),
        ] {
            let fits = |_, _, _| panic!("a size checked for no codec");
            let refused = codec_on_screen_gpu(&mut on_pyrowave(), PyroWave, offered, 0, fits);
            let said = setup_failed_sentence(&refused.expect_err("no codec to pick"));
            assert_eq!(said.map(|said| said.id).as_deref(), words);
        }
    }

    /// A screen whose GPU can't encode the session's size refuses the connect. The client words
    /// it itself, as a setup that failed.
    #[test]
    fn a_screen_whose_gpu_can_t_take_the_size_refuses_the_connect() {
        let offered = punktfunk_core::quic::CODEC_PYROWAVE;
        let too_big = |_, _, _| Err(anyhow!("this GPU encodes up to 1280x720"));
        let codec = crate::encode::Codec::PyroWave;
        let refused = codec_on_screen_gpu(&mut on_pyrowave(), codec, offered, 0, too_big)
            .expect_err("the size is refused");
        assert_eq!(refused.to_string(), "session mode on the screen's GPU");
        assert_eq!(crate::native::setup_failed_sentence(&refused), None);
    }

    /// The chroma and depth of a 4:4:4 client's SDR stream on this host, for each thing that closes
    /// 4:4:4. HEVC follows the encoder's probe, PyroWave its size.
    #[test]
    fn a_444_client_streams_the_chroma_its_facts_leave_open() {
        use crate::encode::Codec::{self, Av1, PyroWave, H264, H265};
        use crate::vdisplay::admission::SampleFormat;
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_444};
        let encoder = crate::encode::resolve();
        let hello = Hello {
            video_caps: VIDEO_CAP_444,
            ..hello_at(mode(1920, 1080, 60))
        };
        let knobs = SessionKnobs {
            sdr10_widen: true,
            ..SessionKnobs::read()
        };
        let base = FormatFacts::of(
            &hello,
            Default::default(),
            None,
            None,
            &knobs,
            None,
            true,
            None,
        );
        let shared = |chroma_444| {
            Some(SampleFormat {
                bit_depth: 8,
                chroma_444,
                full_range: true,
                hdr: false,
            })
        };
        let hevc = crate::capture::capturer_supports_444(encoder.ingests_rgb_444())
            && encoder.can_encode_444_at_depth(H265, 8);
        let pyrowave = crate::encode::pyrowave_mode_fits_rdo(1920, 1080, true);
        let ten = |codec| {
            let sdr10 = crate::session_plan::sdr10_for(None, None, false, true, codec, &encoder);
            if sdr10.chain_ok && encoder.can_encode_10bit(codec) {
                10
            } else {
                8
            }
        };
        // Widened HEVC gives up 4:4:4 on a Mac and its 10 bits on Linux.
        let widened = match ten(H265) {
            10 if cfg!(target_os = "macos") => (false, 10),
            _ if cfg!(target_os = "linux") && hevc => (true, 8),
            depth => (hevc, depth),
        };
        let ten_bit = VIDEO_CAP_10BIT | VIDEO_CAP_444;
        let hd = hello.mode;
        type Tweak<'a> = &'a dyn Fn(&mut FormatFacts);
        type Row<'a> = (&'a str, Codec, Tweak<'a>, punktfunk_core::Mode, (bool, u8));
        let rows: [Row; 11] = [
            ("HEVC", H265, &|_| (), hd, (hevc, 8)),
            ("PyroWave", PyroWave, &|_| (), hd, (pyrowave, 8)),
            (
                "PyroWave at 8K",
                PyroWave,
                &|_| (),
                mode(7680, 4320, 60),
                (false, 8),
            ),
            ("H.264", H264, &|_| (), hd, (false, 8)),
            ("AV1", Av1, &|_| (), hd, (false, 8)),
            (
                "HEVC, not asked",
                H265,
                &|f| f.video_caps = 0,
                hd,
                (false, 8),
            ),
            (
                "PyroWave, not asked",
                PyroWave,
                &|f| f.video_caps = 0,
                hd,
                (false, 8),
            ),
            (
                "PyroWave on a 4:2:0 capture",
                PyroWave,
                &|f| f.owner_format = shared(false),
                hd,
                (false, 8),
            ),
            (
                "PyroWave on a 4:4:4 capture",
                PyroWave,
                &|f| f.owner_format = shared(true),
                hd,
                (pyrowave, 8),
            ),
            (
                "PyroWave, widened",
                PyroWave,
                &|f| f.video_caps = ten_bit,
                hd,
                (pyrowave, ten(PyroWave)),
            ),
            (
                "HEVC, widened",
                H265,
                &|f| f.video_caps = ten_bit,
                hd,
                widened,
            ),
        ];
        for (name, codec, tweak, mode, want) in rows {
            let mut facts = base.clone();
            tweak(&mut facts);
            let v = facts.resolve(codec, &encoder, mode);
            assert_eq!((v.chroma.is_444(), v.bit_depth), want, "{name}");
            assert!(!v.hdr, "{name}");
        }
    }

    /// A session back on a kept display a game runs on asks for that display as it is lit, so the
    /// acquire takes it: an HDR client is told SDR off one lit in SDR, and an SDR client gets SDR
    /// off one lit in HDR. Moved to another compositor, or with no such display, it asks its own.
    #[test]
    fn a_kept_display_with_a_game_stays_as_it_is_lit() {
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_HDR};
        let encoder = crate::encode::resolve();
        let (sdr, hdr) = (0, VIDEO_CAP_10BIT | VIDEO_CAP_HDR);
        for (caps, kept) in [(hdr, false), (sdr, true), (sdr, false)] {
            let mut hello = hello_at(mode(1920, 1080, 60));
            hello.video_caps = caps;
            let mut facts = FormatFacts::of(
                &hello,
                Default::default(),
                Some(crate::vdisplay::Compositor::Gamescope),
                None,
                &SessionKnobs::read(),
                None,
                true,
                None,
            );
            let own = facts.resolve(crate::encode::Codec::H265, &encoder, hello.mode);
            facts.kept_hdr = Some(kept);
            let v = facts.resolve(crate::encode::Codec::H265, &encoder, hello.mode);
            assert_eq!((v.hdr, v.display_hdr), (false, kept), "caps {caps}");
            let moved = facts.moved_to(crate::vdisplay::Compositor::Gamescope, None);
            let v = moved.resolve(crate::encode::Codec::H265, &encoder, hello.mode);
            assert_eq!(v.display_hdr, own.display_hdr, "caps {caps}: its own ask");
        }
        assert!(!hdr_asked(hdr, Some(false)), "SDR, whatever the GPU can");
        assert!(hdr_asked(hdr, Some(true)));
    }

    /// A joiner of a limited-range capture streams limited range; a full-range one leaves its
    /// ask alone, and a session with no shared capture keeps its own.
    #[test]
    fn a_joiner_asks_a_shared_captures_range() {
        use crate::session_plan::StudioAsk;
        use crate::vdisplay::admission::SampleFormat;
        let shared = |full_range| {
            Some(SampleFormat {
                bit_depth: 8,
                chroma_444: false,
                full_range,
                hdr: false,
            })
        };
        let (none, both) = (
            StudioAsk::default(),
            StudioAsk {
                sdr: true,
                hdr: true,
            },
        );
        assert_eq!(asked_under(shared(false), none), both);
        assert_eq!(asked_under(shared(true), both), both);
        assert_eq!(asked_under(shared(true), none), none);
        assert_eq!(asked_under(None, none), none);
    }

    /// The host lowers what a client asked for and never raises it: it knows no panel, so a
    /// 4K rule on a 1080p request is the client's to apply.
    #[test]
    fn a_game_override_only_lowers_the_mode() {
        use punktfunk_core::game_overrides::GameOverrides;
        let held =
            |m, o: &GameOverrides, max| game_override_terms((m, 0, GamepadPref::Auto), o, max).0;
        let o = GameOverrides {
            lines: Some(1080),
            hz: Some(60),
            ..Default::default()
        };
        assert_eq!(held(mode(2560, 1600, 120), &o, 8192), mode(1728, 1080, 60));
        assert_eq!(held(mode(3440, 1440, 144), &o, 8192), mode(2580, 1080, 60));
        assert_eq!(held(mode(1280, 800, 90), &o, 8192), mode(1280, 800, 60));
        assert_eq!(held(mode(1920, 1080, 30), &o, 8192), mode(1920, 1080, 30));
        let up = GameOverrides {
            lines: Some(2160),
            hz: Some(144),
            beyond_screen: true,
            ..Default::default()
        };
        assert_eq!(held(mode(1920, 1080, 60), &up, 8192), mode(1920, 1080, 60));
        let four_k = GameOverrides {
            lines: Some(2160),
            ..Default::default()
        };
        assert_eq!(
            held(mode(7680, 4320, 60), &four_k, 4096),
            mode(3840, 2160, 60)
        );
    }

    /// HDR off clears only the HDR bit, so 10-bit SDR stays the host's own call.
    #[test]
    fn a_game_override_turns_hdr_off_and_names_the_pad() {
        use punktfunk_core::game_overrides::GameOverrides;
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_HDR};
        let m = mode(1920, 1080, 60);
        let asked = (m, VIDEO_CAP_10BIT | VIDEO_CAP_HDR, GamepadPref::Xbox360);
        let o = GameOverrides {
            hdr: Some(false),
            gamepad: Some("dualsense".into()),
            ..Default::default()
        };
        assert_eq!(
            game_override_terms(asked, &o, 8192),
            (m, VIDEO_CAP_10BIT, GamepadPref::DualSense)
        );
        let on = GameOverrides {
            hdr: Some(true),
            ..Default::default()
        };
        let sdr = (m, 0, GamepadPref::Xbox360);
        assert_eq!(
            game_override_terms(sdr, &on, 8192),
            sdr,
            "HDR on is the client's ask"
        );
        assert_eq!(
            game_override_terms(asked, &GameOverrides::default(), 8192),
            asked
        );
    }

    /// A lossless plane falls back to 48 kHz Opus in its own coupling, and its config anchors at
    /// the sequence the first Opus datagram takes.
    #[test]
    fn a_lossless_plane_falls_back_to_opus_in_its_coupling() {
        use punktfunk_core::audio::AudioLayout;
        use punktfunk_core::quic::{AUDIO_CODEC_OPUS, AUDIO_CODEC_PCM};
        let lossless = AudioPlane {
            codec: AUDIO_CODEC_PCM,
            rate_hz: 96_000,
            bits: pcm::BITS_24,
            frame_us: 2000,
            layout: AudioLayout::Standard,
        };
        let opus = lossless.opus_fallback();
        assert_eq!(
            (opus.codec, opus.rate_hz, opus.frame_us, opus.layout),
            (AUDIO_CODEC_OPUS, 48_000, 0, AudioLayout::Standard)
        );
        let cfg = opus.config(6, 1, 700, false);
        assert_eq!(
            (
                cfg.stream,
                cfg.epoch,
                cfg.codec,
                cfg.rate_hz,
                cfg.channels,
                cfg.first_seq
            ),
            (0, 1, AUDIO_CODEC_OPUS, 48_000, 6, 700)
        );
        assert_eq!(cfg.layout, AudioLayout::Standard.wire());
    }

    /// The Game Mode tile asks for gamescope whatever the device prefers. A title does only
    /// while the Game Mode session's Steam takes it, and a connect with no launch never does.
    #[test]
    fn a_launch_into_game_mode_asks_for_gamescope() {
        let (elsewhere, in_game_mode) = (|_: &str| false, |_: &str| true);
        let tile = Some(crate::library::GAME_MODE_ID);
        let gamescope = Some(CompositorPref::Gamescope);
        assert_eq!(game_mode_pref(tile, elsewhere), gamescope);
        assert_eq!(game_mode_pref(Some("steam:570"), elsewhere), None);
        assert_eq!(game_mode_pref(Some("steam:570"), in_game_mode), gamescope);
        assert_eq!(game_mode_pref(None, in_game_mode), None);
    }

    /// The negotiation line names the preference, and a preference that lost says which
    /// side lacks it — a 0x0b client against a 0x0f host, and the reverse.
    #[test]
    fn a_lost_codec_preference_names_the_missing_side() {
        use punktfunk_core::quic::{
            codec_preference_miss, CodecMiss, CODEC_AV1, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE,
        };
        let client = CODEC_H264 | CODEC_HEVC | CODEC_PYROWAVE;
        let host = client | CODEC_AV1;
        let (av1, hevc) = (
            CodecPreference::Known(crate::encode::Codec::Av1),
            CodecPreference::Known(crate::encode::Codec::H265),
        );
        assert_eq!(codec_pref_label(av1), "AV1");
        assert_eq!(codec_pref_label(CodecPreference::None), "none");
        assert_eq!(
            codec_pref_label(CodecPreference::from_byte(0x40)),
            "unknown"
        );

        // No hardware AV1 decode: the host encodes it, the Hello never asked for it.
        let miss = codec_preference_miss(client, host, av1).expect("preference lost");
        assert_eq!(miss, CodecMiss::Client);
        let client_note = codec_miss_note(miss, "AV1", "HEVC");
        assert_eq!(
            client_note,
            "client prefers AV1 but does not advertise it (no decoder) — HEVC picked from \
             the shared set"
        );

        // The other direction: a software-encode host against an AV1-capable client.
        let miss = codec_preference_miss(host, client, av1).expect("preference lost");
        assert_eq!(miss, CodecMiss::Host);
        let host_note = codec_miss_note(miss, "AV1", "HEVC");
        assert!(host_note.contains("this host cannot encode it"));
        assert_ne!(client_note, host_note);

        // Neither side, and the two honoured cases that must stay silent.
        assert_eq!(
            codec_preference_miss(client, client, av1),
            Some(CodecMiss::Both)
        );
        assert_eq!(codec_preference_miss(client, host, hevc), None);
        assert_eq!(
            codec_preference_miss(client, host, CodecPreference::None),
            None
        );
        // A pre-negotiation client (no codec byte) decodes HEVC only.
        assert_eq!(codec_preference_miss(0, host, av1), Some(CodecMiss::Client));
    }

    /// 1472-byte discovery ceiling minus QUIC header + AEAD. Same number `pcm`'s ladder test uses.
    const DGRAM: usize = 1400;
    /// Above the 25 % allowance for every stereo rung (96/24 needs 18.4 Mbps of video).
    const FAT_LINK_KBPS: u32 = 40_000;
    /// Enough for every surround rung (176.4/24 7.1 wants ≥ 135 Mbps). Used only where the
    /// frame ladder is under test, so a row cannot fail on bandwidth first.
    const HUGE_LINK_KBPS: u32 = 200_000;
    /// Host-declared capture (Linux stream-sink). Condition-4 tests vary this; others hold it here.
    const HONEST_CAPTURE: crate::audio::CaptureRate = crate::audio::CaptureRate::Declared;

    /// Decode maps an absent format to 48 kHz/16-bit; that pair must not read as an ask.
    #[test]
    fn default_or_zero_format_is_not_an_ask() {
        assert!(!audio_format_asked(0, 0));
        assert!(!audio_format_asked(48_000, pcm::BITS_16));
        assert!(audio_format_asked(96_000, pcm::BITS_16));
        assert!(audio_format_asked(48_000, pcm::BITS_24));
    }

    /// Happy path; every decline test below is a difference from this.
    #[test]
    fn all_five_conditions_met_resolves_to_the_lossless_plane() {
        for (rate, bits) in [
            (48_000u32, pcm::BITS_16),
            (48_000, pcm::BITS_24),
            (96_000, pcm::BITS_16),
            (96_000, pcm::BITS_24),
        ] {
            let p = resolve_audio_plane(
                true,
                true,
                rate,
                bits,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false,
            );
            assert!(p.is_pcm(), "{rate}/{bits} should have resolved to PCM");
            assert_eq!(p.rate_hz, rate);
            assert_eq!(p.bits, bits);
            // A frame that does not fit is never sent; this plane is never fragmented.
            assert!(
                pcm::frame_payload_bytes(rate, bits, 2, p.frame_us as u32) + pcm::PCM_HEADER_LEN
                    <= DGRAM,
                "{rate}/{bits} chose a {} µs frame that does not fit",
                p.frame_us
            );
        }
    }

    /// Client never asked. This is every ordinary session; it must be the quiet path to Opus.
    #[test]
    fn a_client_that_did_not_ask_gets_opus() {
        let p = resolve_audio_plane(
            false,
            true,
            96_000,
            pcm::BITS_24,
            2,
            HONEST_CAPTURE,
            FAT_LINK_KBPS,
            Some(DGRAM),
            false,
        );
        assert_eq!(p, AudioPlane::opus());
    }

    /// Operator gate off outranks a client that asks; the session stays on Opus.
    #[test]
    fn the_operator_gate_alone_can_decline() {
        let p = resolve_audio_plane(
            true,
            false,
            48_000,
            pcm::BITS_24,
            2,
            HONEST_CAPTURE,
            FAT_LINK_KBPS,
            Some(DGRAM),
            false,
        );
        assert_eq!(p, AudioPlane::opus());
    }

    /// Asserts the operator default, not that a session goes lossless. `CLIENT_CAP_AUDIO_HIRES`
    /// still gates every session. `config()` reads the process environment once.
    #[test]
    fn the_operator_default_is_on() {
        assert!(pf_host_config::config().audio_hires);
    }

    /// Surround is decided by the frame ladder, not a stereo-only rule. Runs on
    /// [`HUGE_LINK_KBPS`] so a declining row cannot fail on bandwidth first.
    #[test]
    fn surround_is_decided_by_the_frame_ladder() {
        // (channels, rate, bits, rung µs). `None` = decline.
        let matrix: [(u8, u32, u8, Option<u16>); 20] = [
            // 5.1. 44.1 kHz fits a longer rung than 48 kHz: a rung is a sample count.
            (6, 44_100, pcm::BITS_16, Some(2500)),
            (6, 44_100, pcm::BITS_24, Some(1500)),
            (6, 48_000, pcm::BITS_16, Some(2000)),
            (6, 48_000, pcm::BITS_24, Some(1500)), // ~667 packets/s
            (6, 88_200, pcm::BITS_16, Some(1000)),
            (6, 88_200, pcm::BITS_24, None),
            (6, 96_000, pcm::BITS_16, Some(1000)),
            (6, 96_000, pcm::BITS_24, None), // 1728 B/ms — over the datagram before the shortest rung
            (6, 176_400, pcm::BITS_16, None),
            (6, 176_400, pcm::BITS_24, None),
            // 7.1 is 4× stereo, so it runs out of ladder 4× sooner. Nothing above 48 kHz fits.
            (8, 44_100, pcm::BITS_16, Some(1500)),
            (8, 44_100, pcm::BITS_24, Some(1000)),
            (8, 48_000, pcm::BITS_16, Some(1500)),
            (8, 48_000, pcm::BITS_24, Some(1000)),
            (8, 88_200, pcm::BITS_16, None),
            (8, 88_200, pcm::BITS_24, None),
            (8, 96_000, pcm::BITS_16, None),
            (8, 96_000, pcm::BITS_24, None),
            (8, 176_400, pcm::BITS_16, None),
            (8, 176_400, pcm::BITS_24, None),
        ];
        for (ch, rate, bits, want_us) in matrix {
            let p = resolve_audio_plane(
                true,
                true,
                rate,
                bits,
                ch,
                HONEST_CAPTURE,
                HUGE_LINK_KBPS,
                Some(DGRAM),
                false,
            );
            match want_us {
                Some(us) => {
                    assert!(
                        p.is_pcm(),
                        "{ch}ch {rate}/{bits} should have resolved to PCM"
                    );
                    assert_eq!(p.frame_us, us, "{ch}ch {rate}/{bits} rung");
                    assert_eq!(p.rate_hz, rate);
                    assert_eq!(p.bits, bits);
                    // A frame over the path MTU is not sent; this plane is never fragmented.
                    assert!(
                        pcm::frame_payload_bytes(rate, bits, ch, us as u32) + pcm::PCM_HEADER_LEN
                            <= DGRAM,
                        "{ch}ch {rate}/{bits} chose a {us} µs frame that does not fit"
                    );
                }
                None => assert_eq!(
                    p,
                    AudioPlane::opus(),
                    "{ch}ch {rate}/{bits} must decline via the ladder, not be carried"
                ),
            }
        }
    }

    /// A client that joins parts gets the 24-bit surround one datagram cannot hold. One that
    /// does not keeps Opus, and a format that fits one datagram keeps its one-datagram rung.
    #[test]
    fn a_client_that_joins_parts_gets_surround_above_48_khz() {
        let resolve = |rate, ch, parts| {
            resolve_audio_plane(
                true,
                true,
                rate,
                pcm::BITS_24,
                ch,
                HONEST_CAPTURE,
                HUGE_LINK_KBPS,
                Some(DGRAM),
                parts,
            )
        };
        for (rate, ch, want_us) in [
            (88_200, 6, Some(2000)),
            (88_200, 8, Some(1500)),
            (96_000, 6, Some(2000)),
            (96_000, 8, Some(1500)),
            (176_400, 6, Some(1000)),
            // Over the datagram send buffer at the shortest rung.
            (176_400, 8, None),
        ] {
            assert_eq!(
                resolve(rate, ch, false),
                AudioPlane::opus(),
                "{rate} {ch}ch"
            );
            let p = resolve(rate, ch, true);
            match want_us {
                Some(us) => {
                    assert_eq!((p.is_pcm(), p.rate_hz, p.frame_us), (true, rate, us));
                    assert!(
                        pcm::frame_payload_bytes(rate, pcm::BITS_24, ch, us as u32) > DGRAM,
                        "{rate} {ch}ch is a frame in parts"
                    );
                }
                None => assert_eq!(p, AudioPlane::opus(), "{rate} {ch}ch"),
            }
        }
        // One datagram first: 48 kHz 7.1 and 96 kHz stereo are the same plane either way.
        for (rate, ch) in [(48_000, 8), (96_000, 2), (48_000, 6)] {
            assert_eq!(resolve(rate, ch, true), resolve(rate, ch, false));
            assert!(resolve(rate, ch, true).is_pcm());
        }
    }

    /// Only a format in the gap between a new connection's datagram and the discovered one
    /// waits. 1 161 bytes at connect, 272 more by the 1 472-byte ceiling.
    #[test]
    fn only_a_frame_mtu_discovery_can_reach_waits_for_it() {
        const NEW: usize = 1161;
        const CLIMB: usize = 272;
        assert!(pcm_awaits_mtu(48_000, pcm::BITS_24, 8, NEW, CLIMB));
        // Fits now: 5.1 takes the 1 ms rung, stereo a longer one.
        assert!(!pcm_awaits_mtu(48_000, pcm::BITS_24, 6, NEW, CLIMB));
        assert!(!pcm_awaits_mtu(96_000, pcm::BITS_24, 2, NEW, CLIMB));
        // Never fits: nothing to wait for.
        assert!(!pcm_awaits_mtu(96_000, pcm::BITS_24, 6, NEW, CLIMB));
        // Already climbed.
        assert!(!pcm_awaits_mtu(48_000, pcm::BITS_24, 8, NEW + CLIMB, 0));
        // The climbed size resolves the plane the wait was for.
        let plane = resolve_audio_plane(
            true,
            true,
            48_000,
            pcm::BITS_24,
            8,
            HONEST_CAPTURE,
            HUGE_LINK_KBPS,
            Some(NEW + CLIMB),
            false,
        );
        assert_eq!((plane.is_pcm(), plane.frame_us), (true, 1000));
        let declined = resolve_audio_plane(
            true,
            true,
            48_000,
            pcm::BITS_24,
            8,
            HONEST_CAPTURE,
            HUGE_LINK_KBPS,
            Some(NEW),
            false,
        );
        assert_eq!(declined, AudioPlane::opus());
    }

    /// A connection asked the moment it opens, 4 bytes short of 48 kHz/24-bit 7.1, waits into
    /// a datagram that carries it. Discovery needs no traffic of ours.
    #[tokio::test]
    async fn a_connection_waits_into_the_frame_it_needs() {
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            (server, conn)
        });
        let client = endpoint::client_insecure().unwrap();
        let _client_conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (_server, conn) = accept.await.unwrap();
        let socket = Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        let link = super::super::link::SessionLink::QuicV2(
            conn.clone(),
            Arc::new(super::super::link::V2Link::new(conn, socket)),
        );
        let got = pcm_datagram(&link, 48_000, pcm::BITS_24, 8).await;
        let fits = got.and_then(|d| pcm::frame_us_for(48_000, pcm::BITS_24, 8, d));
        assert_eq!(fits, Some(1000), "datagram {got:?}");
    }

    /// On an ordinary link surround declines on bandwidth before the ladder. 48/24 5.1 is
    /// 6 912 kbps and wants ≥ 27.6 Mbps of video.
    #[test]
    fn surround_still_needs_a_link_that_can_afford_it() {
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                48_000,
                pcm::BITS_24,
                6,
                HONEST_CAPTURE,
                20_000,
                Some(DGRAM),
                false
            ),
            AudioPlane::opus(),
            "5.1 at 48/24 costs 6 912 kbps — more than a 20 Mbps session's 25 % allowance"
        );
        assert!(resolve_audio_plane(
            true,
            true,
            48_000,
            pcm::BITS_24,
            6,
            HONEST_CAPTURE,
            28_000,
            Some(DGRAM),
            false
        )
        .is_pcm());
    }

    /// 44.1 kHz family. Refusing it now disagrees with `pcm::rate_is_supported` and with clients.
    #[test]
    fn the_44_1_khz_family_resolves_to_the_lossless_plane() {
        for (rate, bits, want_us) in [
            (44_100u32, pcm::BITS_16, 5000u16),
            (44_100, pcm::BITS_24, 5000),
            (88_200, pcm::BITS_16, 3000),
            (88_200, pcm::BITS_24, 2500),
            (176_400, pcm::BITS_16, 1500),
            (176_400, pcm::BITS_24, 1000),
        ] {
            let p = resolve_audio_plane(
                true,
                true,
                rate,
                bits,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false,
            );
            assert!(p.is_pcm(), "{rate}/{bits} should have resolved to PCM");
            assert_eq!(p.rate_hz, rate, "the Welcome must state what was ASKED for");
            assert_eq!(p.bits, bits);
            assert_eq!(p.frame_us, want_us, "{rate}/{bits} rung");
            assert!(
                pcm::frame_payload_bytes(rate, bits, 2, p.frame_us as u32) + pcm::PCM_HEADER_LEN
                    <= DGRAM,
                "{rate}/{bits} chose a {} µs frame that does not fit",
                p.frame_us
            );
        }
        // Must not round 44 100 to 48 000 to make it fit. The Welcome must state what was asked.
        let p = resolve_audio_plane(
            true,
            true,
            44_100,
            pcm::BITS_24,
            2,
            HONEST_CAPTURE,
            FAT_LINK_KBPS,
            Some(DGRAM),
            false,
        );
        assert_eq!(p.rate_hz, 44_100);
    }

    /// Rates outside both families. 192 kHz is out of scope; 16 kHz is a voice rate this plane never offers.
    #[test]
    fn an_unsupported_format_gets_opus() {
        for rate in [192_000u32, 16_000] {
            let p = resolve_audio_plane(
                true,
                true,
                rate,
                pcm::BITS_24,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false,
            );
            assert_eq!(p, AudioPlane::opus(), "{rate} Hz");
        }
        // The gate must read the set off core rather than restate it.
        for rate in [44_100u32, 48_000, 88_200, 96_000, 176_400] {
            assert!(pcm::rate_is_supported(rate), "{rate} Hz");
        }
        for rate in [0u32, 22_050, 32_000, 192_000] {
            assert!(!pcm::rate_is_supported(rate), "{rate} Hz");
        }
        for bits in [8u8, 20, 32] {
            let p = resolve_audio_plane(
                true,
                true,
                48_000,
                bits,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false,
            );
            assert_eq!(p, AudioPlane::opus(), "{bits}-bit");
        }
    }

    /// Capture cannot deliver the rate: decline before Welcome. A silent pass would advertise
    /// 96 kHz and carry interpolated 48 kHz.
    #[test]
    fn a_capture_path_that_cannot_deliver_the_rate_gets_opus() {
        use crate::audio::CaptureRate;
        // Engine 48 kHz. `AUTOCONVERTPCM` would upsample 96; 96 declines, 48 is honoured.
        let engine_48 = CaptureRate::Engine(48_000);
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                96_000,
                pcm::BITS_24,
                2,
                engine_48,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false
            ),
            AudioPlane::opus(),
            "96 kHz on a 48 kHz engine must decline rather than pad"
        );
        assert!(
            resolve_audio_plane(
                true,
                true,
                48_000,
                pcm::BITS_24,
                2,
                engine_48,
                FAT_LINK_KBPS,
                Some(DGRAM),
                false
            )
            .is_pcm(),
            "48 kHz on a 48 kHz engine is bit-exact and must be honoured"
        );
        // Engine above the request is fine (downsample). Decline only when the request is higher.
        assert!(resolve_audio_plane(
            true,
            true,
            48_000,
            pcm::BITS_16,
            2,
            CaptureRate::Engine(96_000),
            FAT_LINK_KBPS,
            Some(DGRAM),
            false
        )
        .is_pcm());
        // Narrow endpoint cannot even do the base rate.
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                48_000,
                pcm::BITS_16,
                2,
                CaptureRate::Engine(24_000),
                FAT_LINK_KBPS,
                Some(DGRAM),
                false
            ),
            AudioPlane::opus()
        );
        // Unknown (unread sink, or probe missed the endpoint): decline every rung.
        for (rate, bits) in [
            (48_000u32, pcm::BITS_16),
            (48_000, pcm::BITS_24),
            (96_000, pcm::BITS_16),
            (96_000, pcm::BITS_24),
        ] {
            assert_eq!(
                resolve_audio_plane(
                    true,
                    true,
                    rate,
                    bits,
                    2,
                    CaptureRate::Unknown,
                    FAT_LINK_KBPS,
                    Some(DGRAM),
                    false
                ),
                AudioPlane::opus(),
                "{rate}/{bits} with an unknowable capture rate"
            );
        }
    }

    /// A held sink bounds the lossless rate the Welcome states: its apps go on rendering at its
    /// own. The plane is negotiated over a loopback connection, as a session's is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_sink_bounds_the_lossless_rate() {
        use punktfunk_core::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() });
        let client = endpoint::client_insecure().unwrap();
        let _client_conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let conn = accept.await.unwrap();
        let socket = Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        let link = super::super::link::SessionLink::QuicV2(
            conn.clone(),
            Arc::new(super::super::link::V2Link::new(conn, socket)),
        );
        let first = crate::native::tests::plain_hello(None, Default::default());
        let flags = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let n = Negotiation {
            conn: &link,
            first: &first,
            source: Punktfunk1Source::Synthetic,
            frames: 0,
            bringup: &crate::bringup::Trace::start("test", Default::default()),
            quit: &flags.0,
            lease_quit: flags.0.clone().into(),
            stop: &flags.1,
            prep_done: std::sync::mpsc::sync_channel(1).0,
            grants: 0,
            expires_in_secs: 0,
            resolved: crate::profiles::Resolved {
                id: "feed0004".into(),
                display_name: "Kid".into(),
                os_account: crate::profiles::OsAccount::Operator,
                home: Default::default(),
                via: crate::profiles::ResolveVia::Asked,
                owner: true,
            },
            knobs: SessionKnobs::read(),
            rollover: None,
            vr: None,
            mgmt_port: 0,
        };
        let mut hello = first.hello.clone();
        hello.client_caps |= punktfunk_core::quic::CLIENT_CAP_AUDIO_HIRES;
        (hello.audio_rate_hz, hello.audio_bits) = (96_000, pcm::BITS_24);
        let plane = |held_rate| negotiate_audio_plane(&n, &hello, 2, held_rate, FAT_LINK_KBPS);
        let (at_96k, _) = plane(Some(96_000)).await.unwrap();
        assert_eq!((at_96k.is_pcm(), at_96k.rate_hz), (true, 96_000));
        let (at_48k, _) = plane(Some(48_000)).await.unwrap();
        assert_eq!(at_48k, AudioPlane::opus());
    }

    /// [`CaptureRate`](crate::audio::CaptureRate) contract, pinned away from the gate.
    #[test]
    fn capture_rate_answers_only_what_it_can_prove() {
        use crate::audio::CaptureRate;
        // Host-declared format is honest at any rate the plane supports.
        assert!(CaptureRate::Declared.can_deliver(48_000));
        assert!(CaptureRate::Declared.can_deliver(96_000));
        // At-or-below the engine; equal is the normal pass, not a conservative edge.
        assert!(CaptureRate::Engine(96_000).can_deliver(96_000));
        assert!(CaptureRate::Engine(96_000).can_deliver(48_000));
        assert!(!CaptureRate::Engine(48_000).can_deliver(96_000));
        assert!(!CaptureRate::Engine(44_100).can_deliver(48_000));
        // Never yes without evidence.
        assert!(!CaptureRate::Unknown.can_deliver(48_000));
        assert!(!CaptureRate::Unknown.can_deliver(96_000));
    }

    /// Link cannot afford it. Audio is outside ABR, so the cost is off the top.
    #[test]
    fn a_link_that_cannot_afford_it_gets_opus() {
        // 5 Mbps affords nothing on the ladder.
        for (rate, bits) in [
            (48_000u32, pcm::BITS_16),
            (48_000, pcm::BITS_24),
            (96_000, pcm::BITS_16),
            (96_000, pcm::BITS_24),
        ] {
            let p = resolve_audio_plane(
                true,
                true,
                rate,
                bits,
                2,
                HONEST_CAPTURE,
                5_000,
                Some(DGRAM),
                false,
            );
            assert_eq!(p, AudioPlane::opus(), "{rate}/{bits} on a 5 Mbps session");
        }
        // 10 Mbps affords 48 kHz at either depth and neither 96 kHz rung.
        assert!(resolve_audio_plane(
            true,
            true,
            48_000,
            pcm::BITS_24,
            2,
            HONEST_CAPTURE,
            10_000,
            Some(DGRAM),
            false
        )
        .is_pcm());
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                96_000,
                pcm::BITS_16,
                2,
                HONEST_CAPTURE,
                10_000,
                Some(DGRAM),
                false
            ),
            AudioPlane::opus()
        );
        // Zero video bitrate can never afford it and must not divide by it.
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                48_000,
                pcm::BITS_16,
                2,
                HONEST_CAPTURE,
                0,
                Some(DGRAM),
                false
            ),
            AudioPlane::opus()
        );
    }

    /// No datagrams, or a datagram too small for the shortest rung: fall back rather than
    /// emit a frame that would never be sent.
    #[test]
    fn a_datagram_that_cannot_carry_a_frame_gets_opus() {
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                48_000,
                pcm::BITS_16,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                None,
                false
            ),
            AudioPlane::opus()
        );
        // 96/24 at 1000 µs is 576 B + 13 header; 200 B cannot carry it.
        assert_eq!(
            resolve_audio_plane(
                true,
                true,
                96_000,
                pcm::BITS_24,
                2,
                HONEST_CAPTURE,
                FAT_LINK_KBPS,
                Some(200),
                false
            ),
            AudioPlane::opus()
        );
    }

    /// E-AC-3 when both are offered; AC-3 codes 7.1 as 5.1. Both run 48 kHz under their label.
    #[test]
    fn resolve_bitstream_plane_prefers_eac3_and_folds_ac3_71() {
        use punktfunk_core::audio::bitstream::{AUDIO_BITSTREAM_AC3, AUDIO_BITSTREAM_EAC3};
        use punktfunk_core::quic::{AUDIO_CODEC_AC3, AUDIO_CODEC_EAC3};
        let both = AUDIO_BITSTREAM_AC3 | AUDIO_BITSTREAM_EAC3;
        let (p, ch) = resolve_bitstream_plane(both, 8, FAT_LINK_KBPS, Some(DGRAM)).unwrap();
        assert_eq!((p.codec, ch, p.frame_us), (AUDIO_CODEC_EAC3, 8, 16_000));
        assert_eq!((p.rate_hz, p.bits), (48_000, pcm::BITS_16));
        assert!(p.is_bitstream() && !p.is_pcm());
        let ac3 = |ch| resolve_bitstream_plane(AUDIO_BITSTREAM_AC3, ch, FAT_LINK_KBPS, Some(DGRAM));
        let (p, ch) = ac3(8).unwrap();
        assert_eq!((p.codec, ch, p.frame_us), (AUDIO_CODEC_AC3, 6, 32_000));
        assert_eq!(ac3(3).unwrap().1, 2, "a count off the table is stereo");
    }

    /// No ask, no datagrams, or a link that cannot spare the fixed rate: no passthrough.
    #[test]
    fn resolve_bitstream_plane_declines_without_an_ask_datagrams_or_budget() {
        use punktfunk_core::audio::bitstream::AUDIO_BITSTREAM_EAC3;
        assert_eq!(
            resolve_bitstream_plane(0, 6, FAT_LINK_KBPS, Some(DGRAM)),
            None
        );
        assert_eq!(
            resolve_bitstream_plane(0x80, 6, FAT_LINK_KBPS, Some(DGRAM)),
            None,
            "a bit this host does not know"
        );
        let eac3 = |kbps, dgram| resolve_bitstream_plane(AUDIO_BITSTREAM_EAC3, 6, kbps, dgram);
        assert_eq!(eac3(FAT_LINK_KBPS, None), None);
        // E-AC-3 5.1 is 640 kbps, a quarter of 2 560.
        assert!(eac3(2_560, Some(DGRAM)).is_some());
        assert_eq!(eac3(2_559, Some(DGRAM)), None);
        assert_eq!(eac3(0, Some(DGRAM)), None);
    }

    /// Every plane the gate grants opens an omur stream: core's rate table is on omur's ladder.
    #[test]
    fn resolve_bitstream_plane_grants_only_what_omur_encodes() {
        use punktfunk_core::audio::bitstream::{self, AUDIO_BITSTREAM_AC3, AUDIO_BITSTREAM_EAC3};
        let mut rows = 0;
        for asked in [AUDIO_BITSTREAM_AC3, AUDIO_BITSTREAM_EAC3] {
            for channels in [2, 6, 8] {
                let (p, ch) =
                    resolve_bitstream_plane(asked, channels, HUGE_LINK_KBPS, Some(DGRAM)).unwrap();
                let config = super::super::audio::omur_config(p, ch).unwrap();
                assert_eq!(config.bitrate_kbps(), bitstream::bitrate_kbps(p.codec, ch));
                assert_eq!(
                    config.frame_samples(),
                    bitstream::frame_samples(p.codec, p.frame_us.into())
                );
                rows += usize::from(channels == ch);
            }
        }
        assert_eq!(rows, 5, "every non-zero row of the table");
    }

    /// Opus fallback is the pre-hi-res wire form; a drift would force every client to parse new fields.
    #[test]
    fn the_opus_fallback_is_the_legacy_wire_form() {
        let p = AudioPlane::opus();
        assert_eq!(p.codec, punktfunk_core::quic::AUDIO_CODEC_OPUS);
        assert_eq!(p.rate_hz, punktfunk_core::audio::SAMPLE_RATE_HZ);
        assert_eq!(p.bits, pcm::BITS_16);
        assert_eq!(p.frame_us, 0);
        assert!(!p.is_pcm());
    }

    /// A wish counts only with the grant, on the desk and without the env pin; then it names the
    /// screen and its topology. `main` is `second` where the desktop has no main screen.
    #[test]
    fn a_wish_counts_with_the_grant_on_the_desk_without_the_pin() {
        use ScreenWish::{Main, Monitor, Only, Second};
        let own = |t| Some((DisplayTarget::Own, Some(t)));
        let granted = |w: &ScreenWish, primary| asked(Some(w), true, true, false, primary);
        assert_eq!(granted(&Only, true), own(Topology::Exclusive));
        assert_eq!(granted(&Main, true), own(Topology::Primary));
        assert_eq!(
            granted(&Main, false),
            own(Topology::Extend),
            "no main screen"
        );
        assert_eq!(granted(&Second, true), own(Topology::Extend));
        let tv = Monitor("HDMI-A-1".into());
        assert_eq!(
            granted(&tv, true),
            Some((DisplayTarget::Monitor("HDMI-A-1".into()), None))
        );
        assert_eq!(
            asked(Some(&Only), false, true, false, true),
            None,
            "no grant"
        );
        assert_eq!(asked(Some(&Only), true, false, false, true), None, "a seat");
        assert_eq!(
            asked(Some(&tv), true, true, true, true),
            None,
            "the env pin"
        );
        assert_eq!(asked(None, true, true, false, true), None, "no wish");
    }

    /// An invited device that joins a stream takes that stream's screen, a monitor or a virtual
    /// display, before the monitor set for every device. One that only joins streams keeps that.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_invited_joiner_takes_the_screen_of_the_stream() {
        use crate::vdisplay::{admission::LiveDisplay, policy};
        const TEST: &str = "an_invited_joiner_takes_the_screen_of_the_stream";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        // No compositor answers a Linux test; macOS lists the monitors it has.
        #[cfg(target_os = "linux")]
        let on = "DP-1".to_string();
        #[cfg(target_os = "macos")]
        let on = crate::vdisplay::monitors::main_display();
        let monitor = |connector: &str| Some(DisplayTarget::Monitor(connector.into()));
        let (friend, second) = ([7; 32], [8; 32]);
        let stored = policy::prefs().update(|p| {
            p.screen = monitor("HDMI-A-9");
            for device in [friend, second] {
                let row = p.clients.entry(hex::encode(device)).or_default();
                row.mode_conflict = Some(policy::ModeConflict::Join);
                row.joins_desk = (device == friend).then_some(true);
            }
            true
        });
        assert!(stored.unwrap());
        let settled = |device, monitor: Option<&str>| {
            let owner = LiveDisplay {
                monitor: monitor.map(str::to_owned),
                ..live_display()
            };
            settle_screen(Some(device), false, None, Some(owner), None, false)
        };
        let beside = settled(friend, Some(&on));
        assert_eq!(beside.wanted, monitor(&on));
        assert_eq!(beside.echo, Some(ScreenEcho::Monitor(on)));
        assert!(beside.role.is_none() && beside.topology.is_none());
        for (device, wanted) in [
            (friend, Some(DisplayTarget::Own)),
            (second, monitor("HDMI-A-9")),
        ] {
            let shared = settled(device, None);
            assert_eq!((shared.wanted, shared.echo), (wanted, None));
        }
    }

    /// Each reason, and the precedence 1, 4, 3, 2. Off the desk only a wish is answered, with
    /// no role; with no wish only an earlier session changes what the session asked.
    #[test]
    fn the_role_echo_names_why_a_session_did_not_get_what_it_asked() {
        use RoleReason::{AsAsked, MonitorsHeld, NoMonitors, NotAllowed, Unavailable};
        let echo = |role, reason| Some(RoleEcho { role, reason });
        let second = Some(Role::Second);
        assert_eq!(
            role_echo(true, false, false, second, true, true),
            echo(None, NotAllowed)
        );
        assert_eq!(
            role_echo(true, true, false, second, true, true),
            echo(None, NoMonitors)
        );
        assert_eq!(
            role_echo(true, true, true, second, true, true),
            echo(second, Unavailable)
        );
        assert_eq!(
            role_echo(true, true, true, second, false, true),
            echo(second, MonitorsHeld)
        );
        assert_eq!(
            role_echo(false, false, true, second, false, true),
            echo(second, MonitorsHeld),
            "the first-session rule without a wish"
        );
        assert_eq!(
            role_echo(false, false, true, second, false, false),
            echo(second, AsAsked)
        );
        assert_eq!(
            role_echo(true, true, true, None, false, false),
            echo(None, AsAsked),
            "a copy of a monitor"
        );
        assert_eq!(role_echo(false, true, false, second, false, false), None);
    }
}

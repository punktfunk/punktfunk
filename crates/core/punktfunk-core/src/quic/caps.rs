//! Handshake capability bits, codec pick, chroma idc, and CICP colour on Hello/Welcome.
//!
//! Each `*_CAP_*` constant is one bit of [`Hello::video_caps`], [`Hello::client_caps`],
//! [`Welcome::host_caps`], or [`Welcome::host_caps2`]. Zero (or a missing trailing byte)
//! is an older peer. Most features are capable-and-agreed: the client asks, the host
//! answers, and only then does the wire shape change.
//!
//! [`resolve_codec`] intersects advertised codecs with what the host can emit; PyroWave
//! is opt-in via [`Hello::preferred_codec`], not the default ladder. [`ColorInfo`] is the
//! static CICP; ST.2086 mastering metadata rides the HDR meta datagram instead.
//!
//! `VIDEO_CAP_MULTI_SLICE` is the last `video_caps` bit; `HOST_CAP_AUDIO_HIRES` is the
//! last `host_caps` bit — further host caps already use `host_caps2`. Evidence: `design/`.
//!
//! A new `*_CAP_*` or `CODEC_*` constant goes in the matching table in `tests::CAP_TABLES`;
//! `every_cap_constant_is_tabled` fails until it does.

use super::v2::features::{FeatureSet, LIVE_FEATURES};

/// [`Hello::video_caps`]: client can decode Main10. Without [`VIDEO_CAP_HDR`] this is
/// 10-bit SDR — Main10 under a BT.709 SDR VUI; neither display's colour state is touched.
pub const VIDEO_CAP_10BIT: u8 = 0x01;
/// [`Hello::video_caps`]: client can present BT.2020 PQ HDR10. Implies 10-bit; set with
/// [`VIDEO_CAP_10BIT`].
pub const VIDEO_CAP_HDR: u8 = 0x02;
/// [`Hello::video_caps`]: client asks for 4:4:4. With [`CLIENT_CAP_PYROWAVE_ONLY_444`],
/// only PyroWave can meet the ask; otherwise HEVC can too. The host and GPU must allow
/// it. [`Welcome::chroma_format`] names what it sends.
pub const VIDEO_CAP_444: u8 = 0x04;
/// [`Hello::video_caps`]: client consumes per-AU host-timing datagrams (`HOST_TIMING_MAGIC`,
/// 0xCF). The host emits them only when this bit is set. Observability only.
pub const VIDEO_CAP_HOST_TIMING: u8 = 0x08;
/// [`Hello::video_caps`]: the reassembler keeps speed-test probe filler in its own
/// frame-index space ([`crate::packet::FLAG_PROBE`]). Without this, a mid-session probe
/// burns video indexes the pump never sees, so the next real AU looks like a multi-thousand
/// frame loss. The host probes only clients that set this bit; others get a zeroed
/// [`ProbeResult`].
pub const VIDEO_CAP_PROBE_SEQ: u8 = 0x10;
/// [`Hello::video_caps`]: the reassembler accepts streamed access units. Non-final blocks
/// leave as sentinels before the AU size is known; the FINAL block carries the real
/// totals. A geometry mismatch drops the frame. Hosts stream only to clients that set
/// this bit; others get a whole-AU seal.
pub const VIDEO_CAP_STREAMED_AU: u8 = 0x20;
/// [`Hello::video_caps`]: client can open ChaCha20-Poly1305 session datagrams and wants
/// them (software-AES targets). The host grants only when `PUNKTFUNK_CHACHA20` allows, and
/// says so in the `ServerHello` suite.
pub const VIDEO_CAP_CHACHA20: u8 = 0x40;
/// [`Hello::video_caps`]: the decoder accepts multi-slice AUs. The embedder sets this from
/// the decode stack — some mobile/TV SoCs wedge on multi-slice HEVC — not from a host
/// default. The host uses >1 slice only toward this bit (`PUNKTFUNK_NVENC_SLICES` still
/// overrides). Last free `video_caps` bit; the next cap needs a second byte (ABI bump).
pub const VIDEO_CAP_MULTI_SLICE: u8 = 0x80;

/// [`Welcome::host_caps`]: host applies
/// [`InputKind::GamepadState`](crate::input::InputKind::GamepadState) snapshots. A capable
/// client then sends full per-pad state (idempotent on the lossy datagram plane) instead
/// of per-transition button/axis events.
pub const HOST_CAP_GAMEPAD_STATE: u8 = 0x01;

/// [`Welcome::host_caps`]: host has a clipboard backend and the operator did not disable
/// it, so the client may offer the toggle. Nothing clipboard-related happens until a
/// [`ClipControl`] `{ enabled: true }` crosses (`design/clipboard-and-file-transfer.md`).
pub const HOST_CAP_CLIPBOARD: u8 = 0x02;

/// [`Welcome::host_caps`]: the inject backend can type committed Unicode
/// ([`InputKind::TextInput`](crate::input::InputKind::TextInput)). Windows, macOS, wlroots,
/// KWin with keysyms and gamescope's input method can; GNOME's libei only presses layout
/// keycodes and leaves this clear. Absent the bit, the client keeps VK synthesis.
pub const HOST_CAP_TEXT_INPUT: u8 = 0x04;

/// [`Hello::client_caps`]: the client draws the host cursor locally from
/// [`CursorShape`](super::control::CursorShape) and
/// [`CursorState`](super::datagram::CursorState) `0xD0`. When the host answers
/// [`HOST_CAP_CURSOR`], it must stop blending the cursor into the video
/// (`SessionPlan.cursor_blend = false`) or the user sees it twice.
pub const CLIENT_CAP_CURSOR: u8 = 0x01;

/// [`Hello::client_caps`]: the client can decode the redundant desktop-audio plane
/// ([`AUDIO_RED_MAGIC`](super::datagram::AUDIO_RED_MAGIC), `0xD2`). Active only when the
/// host answers [`HOST_CAP_AUDIO_RED`]. A client may always set this bit: a host that
/// declines keeps the plain `0xC9` plane.
pub const CLIENT_CAP_AUDIO_RED: u8 = 0x04;
/// [`Hello::client_caps`]: the client understands the pad-audio plane
/// ([`PAD_AUDIO_MAGIC`](super::datagram::PAD_AUDIO_MAGIC), `0xD1`) and
/// [`HidOutput::AudioCtl`](super::datagram::HidOutput). Active only when the host answers
/// [`HOST_CAP_PAD_AUDIO`] and the pad's arrival declared a renderer
/// ([`crate::input::ARRIVAL_FLAG_PAD_AUDIO_HAPTICS`] / `_SPEAKER`). A C embedder drains
/// `punktfunk_connection_next_pad_audio` and declares its pads with
/// `punktfunk_connection_set_pad_audio_caps`.
pub const CLIENT_CAP_PAD_AUDIO: u8 = 0x08;

/// [`Welcome::host_caps`]: the host can forward the cursor out-of-band (Linux portal
/// `SPA_META_Cursor`, Windows the IddCx hardware-cursor channel). Not gamescope (capture has
/// no cursor). Set only when the client asked via [`CLIENT_CAP_CURSOR`].
pub const HOST_CAP_CURSOR: u8 = 0x08;

/// [`Welcome::host_caps`]: the host injects [`PenBatch`](super::pen::PenBatch) `0xCC/0x05`
/// into a virtual tablet (`design/pen-tablet-input.md`). Absent the bit, the client folds
/// pen into touch and [`NativeClient::send_pen`](crate::client::NativeClient::send_pen)
/// refuses.
pub const HOST_CAP_PEN: u8 = 0x10;

/// [`Welcome::host_caps`]: the wire is the redundant desktop-audio plane
/// ([`AUDIO_RED_MAGIC`](super::datagram::AUDIO_RED_MAGIC), `0xD2`), not plain `0xC9`. Set
/// only when the client asked. The host decides redundancy once, at the handshake, and keeps
/// it for the session.
pub const HOST_CAP_AUDIO_RED: u8 = 0x20;
/// [`Welcome::host_caps`]: the host can capture pad audio onto
/// [`PAD_AUDIO_MAGIC`](super::datagram::PAD_AUDIO_MAGIC) `0xD1`. Set only when the client
/// asked via [`CLIENT_CAP_PAD_AUDIO`]. When both bits agree, the host emits `0xD1` toward
/// pads whose arrivals declared a renderer. A C embedder declares one with
/// `punktfunk_connection_set_pad_audio_caps`.
pub const HOST_CAP_PAD_AUDIO: u8 = 0x40;

/// [`Hello::client_caps`]: the client can play the lossless audio plane
/// ([`AUDIO_PCM_MAGIC`](super::datagram::AUDIO_PCM_MAGIC), `0xD3`) at the rate/depth it
/// asked in Hello, **and** the user turned it on. This plane costs megabits a second
/// ([`bitrate_kbps`](crate::audio::pcm::bitrate_kbps)) where Opus costs kilobits, and sits
/// outside the ABR loop, so both ends must ask. A client that cannot open that output format
/// must not set this bit.
pub const CLIENT_CAP_AUDIO_HIRES: u8 = 0x10;

/// [`Hello::client_caps`]: leave the host's own playback devices alone — tap the current
/// default instead of re-routing the mix onto a silent endpoint. Request-only: no
/// `HOST_CAP` echo; an older host ignores it and still re-routes. Concurrent sessions share
/// host-global wiring, so any live session that asked wins until it ends.
pub const CLIENT_CAP_KEEP_HOST_AUDIO: u8 = 0x20;

/// [`Hello::client_caps`]: the client's [`VIDEO_CAP_444`] ask is backed only by PyroWave.
/// If HEVC wins, stream 4:2:0. Without this bit, the ask can apply to either codec.
pub const CLIENT_CAP_PYROWAVE_ONLY_444: u8 = 0x80;

/// [`Welcome::host_caps`]: the session is on the lossless audio plane
/// ([`AUDIO_PCM_MAGIC`](super::datagram::AUDIO_PCM_MAGIC), `0xD3`). A wire statement, not
/// an offer: the client must open from
/// [`Welcome::audio_rate_hz`](super::handshake::Welcome::audio_rate_hz) /
/// [`audio_bits`](super::handshake::Welcome::audio_bits) /
/// [`audio_frame_us`](super::handshake::Welcome::audio_frame_us), never from what it asked.
/// The host does not drop back mid-session (the device is open at a fixed
/// format). Last free `host_caps` bit; the next cap needs a second byte (already
/// [`Welcome::host_caps2`]).
pub const HOST_CAP_AUDIO_HIRES: u8 = 0x80;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): idle-keepalive re-encodes
/// carry [`USER_FLAG_REPEAT`](crate::packet::USER_FLAG_REPEAT). Against a host that
/// advertises this, an unflagged AU is new content; against an older host the client must
/// treat activity as unknown.
pub const HOST_CAP2_REPEAT_MARK: u8 = 0x01;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): the injector puts wire touch
/// contacts on the desktop. Linux libei / gamescope-EIS / KWin set it; wlroots
/// virtual-pointer has no touch protocol, and Windows below build 1809 cannot create
/// `PT_TOUCH`. Without the bit a passthrough client falls back to trackpad — otherwise
/// contacts vanish with no error (`design/touch-client-overlay.md`).
pub const HOST_CAP2_TOUCH: u8 = 0x02;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): the host reads the
/// `ClientHello` entries. Every host sets it.
pub const HOST_CAP2_EXT: u8 = 0x04;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): the injector consumes
/// [`InputKind::Scroll`](crate::input::InputKind::Scroll) — source/phase-aware
/// normalized scroll. Without the bit the client's outbound seam converts each
/// event to the legacy `MouseScroll` vocabulary instead; the host never sees both.
pub const HOST_CAP2_SCROLL: u8 = 0x08;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): the host serves
/// [`ProbeRequest`](crate::quic::ProbeRequest)s from the moment the data plane is bound,
/// before its pipeline exists and without the one-per-10 s spacing, until the first video
/// frame leaves. That window is what the client's bring-up ramp measures the link in; a
/// client that does not see the bit runs the legacy burst beside live video.
pub const HOST_CAP2_RAMP: u8 = 0x10;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2), reserved: every feedback window
/// carries the delivery count, so no end reads this bit.
pub const HOST_CAP2_DELIVERY: u8 = 0x20;

/// [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2): the host reads
/// [`InputEdge`](super::control::InputEdge) off the control stream. Toward this bit the
/// client sends every key and mouse-button press and release and every character of text
/// there, where QUIC resends what the network drops and keeps text behind the Backspaces
/// before it. Motion, scroll and pads stay datagrams. Without the bit every event is a datagram.
pub const HOST_CAP2_INPUT_EDGES: u8 = 0x40;

/// The [`Welcome::host_caps`](crate::quic::Welcome::host_caps) bits a
/// [`SessionCaps`](crate::quic::SessionCaps) may move, because the compositor decides them. Every
/// other bit stays as the Welcome said.
/// cbindgen:ignore
pub const LIVE_HOST_CAPS: u8 = HOST_CAP_TEXT_INPUT | HOST_CAP_CURSOR | HOST_CAP_PEN;
/// [`LIVE_HOST_CAPS`] for [`Welcome::host_caps2`](crate::quic::Welcome::host_caps2).
/// cbindgen:ignore
pub const LIVE_HOST_CAPS2: u8 = HOST_CAP2_TOUCH;

/// `(host_caps, host_caps2, features)` after the host sent `new`: the bits of
/// [`LIVE_HOST_CAPS`], [`LIVE_HOST_CAPS2`] and
/// [`LIVE_FEATURES`](crate::quic::v2::features::LIVE_FEATURES) as `new` has them, the rest as in
/// `old`.
pub fn apply_live(
    old: (u8, u8, FeatureSet),
    new: &crate::quic::SessionCaps,
) -> (u8, u8, FeatureSet) {
    (
        old.0 & !LIVE_HOST_CAPS | new.host_caps & LIVE_HOST_CAPS,
        old.1 & !LIVE_HOST_CAPS2 | new.host_caps2 & LIVE_HOST_CAPS2,
        old.2.moved(LIVE_FEATURES, new.features),
    )
}

pub use pf_video_codec::Codec;

/// [`Hello::video_codecs`]: H.264 / AVC. The software encode path emits H.264, so a client
/// that wants to stream from a GPU-less host must advertise this.
pub const CODEC_H264: u8 = 0x01;
/// [`Hello::video_codecs`]: H.265 / HEVC. A peer that omits [`Hello::video_codecs`] is
/// treated as HEVC-only.
pub const CODEC_HEVC: u8 = 0x02;
/// [`Hello::video_codecs`]: AV1.
pub const CODEC_AV1: u8 = 0x04;
/// [`Hello::video_codecs`]: PyroWave (opt-in wired-LAN intra-only wavelet,
/// `design/pyrowave-codec-plan.md`). Deliberately absent from [`resolve_codec`]'s ladder:
/// selected only as the preference — the client's [`Hello::preferred_codec`], or the host's
/// Encoder pin for a client that names none. The bit means the bitstream of the vendored pin
/// (`crates/codec/pyrowave-sys/vendor/pyrowave/PUNKTFUNK-VENDOR.txt`); upstream has no version
/// field, so a bitstream-changing vendor bump bumps the punktfunk protocol instead.
pub const CODEC_PYROWAVE: u8 = 0x08;

/// The `CODEC_*` constant of `codec`. The match has no wildcard arm, so a new [`Codec`] does not
/// build until it has its constant here, where the C header reads it.
const fn codec_constant(codec: Codec) -> u8 {
    match codec {
        Codec::H264 => CODEC_H264,
        Codec::H265 => CODEC_HEVC,
        Codec::Av1 => CODEC_AV1,
        Codec::PyroWave => CODEC_PYROWAVE,
    }
}

// Every codec's bit is its `CODEC_*` constant.
const _: () = {
    let mut i = 0;
    while i < Codec::ALL.len() {
        assert!(codec_constant(Codec::ALL[i]) == Codec::ALL[i].bit());
        i += 1;
    }
};

/// The codec a client asks for in [`Hello::preferred_codec`]: a wish the host may not share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodecPreference {
    /// Byte `0`: the host chooses.
    #[default]
    None,
    /// One row's bit.
    Known(Codec),
    /// Any other byte, a two-bit one included. Kept as sent, so the host can log it and name
    /// the side that lacks it.
    Unknown(u8),
}

impl CodecPreference {
    /// The preference a wire byte states.
    pub const fn from_byte(byte: u8) -> CodecPreference {
        match (byte, Codec::from_bit(byte)) {
            (0, _) => CodecPreference::None,
            (_, Some(codec)) => CodecPreference::Known(codec),
            (_, None) => CodecPreference::Unknown(byte),
        }
    }

    /// The byte as read: `0` for none, a codec's bit, or an unknown byte unchanged.
    pub const fn bits(self) -> u8 {
        match self {
            CodecPreference::None => 0,
            CodecPreference::Known(codec) => codec.bit(),
            CodecPreference::Unknown(byte) => byte,
        }
    }
}

/// Pick the one codec the host will emit: client's [`Hello::video_codecs`] (`0` = older
/// client, HEVC-only) intersected with `host_capable`. `preferred` wins when it is in the
/// shared set; else HEVC > AV1 > H.264. [`CODEC_PYROWAVE`] is not on that
/// ladder — only the preferred path can return it. `None` when nothing the ladder may pick
/// is shared; the caller refuses the session rather than emit an undecodable stream.
pub fn resolve_codec(
    client_codecs: u8,
    host_capable: u8,
    preferred: CodecPreference,
) -> Option<Codec> {
    let shared = advertised(client_codecs) & host_capable;
    if shared == 0 {
        return None;
    }
    // A preference's byte may hold several bits. Keep the lowest set bit of the intersection,
    // so a multi-bit value cannot pick a codec outside the shared set. A bit no codec has is
    // no preference.
    let want = shared & preferred.bits();
    if let Some(codec) = Codec::from_bit(want & want.wrapping_neg()) {
        return Some(codec);
    }
    [Codec::H265, Codec::Av1, Codec::H264]
        .into_iter()
        .find(|c| shared & c.bit() != 0)
}

/// What the client can decode. `0` is a missing codec byte: every pre-negotiation build
/// decoded HEVC. Spelled once so the host's pick, its mid-session codec switch,
/// [`codec_preference_miss`] and the client's check of the host's answer can't disagree.
pub fn advertised(client_codecs: u8) -> u8 {
    if client_codecs == 0 {
        CODEC_HEVC
    } else {
        client_codecs
    }
}

/// Which side lacks the codec the client asked for, when [`resolve_codec`] could not honour
/// [`Hello::preferred_codec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecMiss {
    /// The client named a codec it never advertised — no decoder on that device.
    Client,
    /// The client decodes it; this host's encoders cannot emit it.
    Host,
    /// Neither side has it.
    Both,
}

/// Why the preference lost, for the operator line beside the negotiated codec. `None` when
/// there is no preference or it won — including [`CODEC_PYROWAVE`], which only a preference
/// can select. The pick stands either way; this only names the missing side.
pub fn codec_preference_miss(
    client_codecs: u8,
    host_capable: u8,
    preferred: CodecPreference,
) -> Option<CodecMiss> {
    let client = advertised(client_codecs);
    let preferred = preferred.bits();
    if preferred == 0 || client & host_capable & preferred != 0 {
        return None;
    }
    Some(
        match (client & preferred != 0, host_capable & preferred != 0) {
            (false, true) => CodecMiss::Client,
            (true, false) => CodecMiss::Host,
            _ => CodecMiss::Both,
        },
    )
}

/// The rate a session runs at, `0` = Automatic. Under PyroWave the stored rate only says
/// Fixed, so a client that offered PyroWave as its preference sends it whatever the codec;
/// if the host negotiates another codec the number would become that codec's fixed rate.
/// That session is Automatic instead. Host and client both apply this to the Hello's rate,
/// so neither reads a Fixed the other does not.
pub fn session_bitrate_kbps(
    asked_kbps: u32,
    preferred: CodecPreference,
    client_codecs: u8,
    negotiated: u8,
) -> u32 {
    let offered =
        preferred == CodecPreference::Known(Codec::PyroWave) && client_codecs & CODEC_PYROWAVE != 0;
    if offered && negotiated != CODEC_PYROWAVE {
        0
    } else {
        asked_kbps
    }
}

/// HEVC `chroma_format_idc` 4:2:0. Default when a peer omits [`Welcome::chroma_format`].
pub const CHROMA_IDC_420: u8 = 1;
/// HEVC `chroma_format_idc` 4:4:4 (Range Extensions).
pub const CHROMA_IDC_444: u8 = 3;

/// Per-session CICP (ITU-T H.273) the host resolved, on [`Welcome`]. Configure the
/// decoder/presenter from these; do not infer from bitstream VUI. A `ServerHello` without the
/// bytes reads as [`ColorInfo::SDR_BT709`]. ST.2086 + CLL can change mid-stream, so they ride
/// [`HDR_META_MAGIC`] rather than this fixed struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorInfo {
    /// CICP colour primaries: 1 = BT.709, 9 = BT.2020.
    pub primaries: u8,
    /// CICP transfer characteristics: 1 = BT.709, 16 = PQ (SMPTE ST.2084), 18 = HLG.
    pub transfer: u8,
    /// CICP matrix coefficients: 1 = BT.709, 9 = BT.2020 non-constant-luminance.
    pub matrix: u8,
    /// `video_full_range_flag`: 0 = limited/studio range, 1 = full range.
    pub full_range: u8,
}

impl ColorInfo {
    pub const CP_BT709: u8 = 1;
    pub const CP_BT2020: u8 = 9;
    pub const TRC_BT709: u8 = 1;
    pub const TRC_PQ: u8 = 16;
    pub const TRC_HLG: u8 = 18;
    pub const MC_BT709: u8 = 1;
    /// CICP matrix 9: BT.2020 NCL. Never emit 10 (constant-luminance) — no client decodes it.
    pub const MC_BT2020_NCL: u8 = 9;

    /// SDR: full range, so a desktop's 0 and 255 survive the trip and every code level is used.
    pub const SDR_BT709: ColorInfo = ColorInfo {
        primaries: Self::CP_BT709,
        transfer: Self::TRC_BT709,
        matrix: Self::MC_BT709,
        full_range: 1,
    };

    /// Studio-range SDR: what every host before full range sends, and [`ColorInfo`]'s `Default`.
    pub const SDR_BT709_STUDIO: ColorInfo = ColorInfo {
        primaries: Self::CP_BT709,
        transfer: Self::TRC_BT709,
        matrix: Self::MC_BT709,
        full_range: 0,
    };

    /// HDR10: full range, like SDR.
    pub const HDR10_BT2020_PQ: ColorInfo = ColorInfo {
        primaries: Self::CP_BT2020,
        transfer: Self::TRC_PQ,
        matrix: Self::MC_BT2020_NCL,
        full_range: 1,
    };

    /// The colour a session encodes: HDR by the HDR verdict, not the depth (10-bit SDR is
    /// Main10 under BT.709), at the range the encoder writes.
    pub const fn for_session(hdr: bool, full_range: bool) -> ColorInfo {
        let base = if hdr {
            Self::HDR10_BT2020_PQ
        } else {
            Self::SDR_BT709
        };
        ColorInfo {
            full_range: full_range as u8,
            ..base
        }
    }

    /// PQ also needs a [`HdrMeta`] datagram; HLG does not.
    pub fn is_hdr(&self) -> bool {
        self.transfer == Self::TRC_PQ || self.transfer == Self::TRC_HLG
    }

    /// `[primaries, transfer, matrix, full_range]`, the order a `StreamConfig` carries.
    pub fn cicp(&self) -> [u8; 4] {
        [self.primaries, self.transfer, self.matrix, self.full_range]
    }

    pub fn from_cicp([primaries, transfer, matrix, full_range]: [u8; 4]) -> ColorInfo {
        ColorInfo {
            primaries,
            transfer,
            matrix,
            full_range,
        }
    }
}

impl Default for ColorInfo {
    fn default() -> Self {
        Self::SDR_BT709_STUDIO
    }
}

/// What a video decoder is built for. It moves only at an epoch whose `StreamConfig` says so,
/// and only toward a client in [`FEATURE_FORMAT_EPOCH`](super::v2::registry::FEATURE_FORMAT_EPOCH).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoFormat {
    pub codec: Codec,
    /// `8`, or `10` for Main10 and 10-bit AV1.
    pub bit_depth: u8,
    pub color: ColorInfo,
    /// HEVC `chroma_format_idc`: [`CHROMA_IDC_420`] or [`CHROMA_IDC_444`].
    pub chroma_format: u8,
}

impl VideoFormat {
    /// The format the session opened with.
    pub fn of_welcome(w: &super::Welcome) -> VideoFormat {
        VideoFormat {
            codec: w.codec,
            bit_depth: w.bit_depth,
            color: w.color,
            chroma_format: w.chroma_format,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::audio::pcm::BITS_16;
    use crate::audio::SAMPLE_RATE_HZ;
    use crate::config::{CompositorPref, FecConfig, FecScheme, GamepadPref, Mode};
    use crate::quic::v2::hello::ServerHello;
    use crate::quic::v2::msg::V2Message;
    use crate::quic::*;

    /// A `SessionCaps` moves the live bits both ways and no other bit, whatever it carries.
    #[test]
    fn a_live_update_moves_only_the_live_bits() {
        use crate::quic::v2::{features::FeatureSet, registry::*};
        let none = FeatureSet::default();
        let fixed = none.with(FEATURE_VR_OFFER).with(FEATURE_LIVE_CAPS);
        let welcome = (HOST_CAP_CLIPBOARD, HOST_CAP2_SCROLL, fixed);
        let all = SessionCaps {
            compositor: CompositorPref::Kwin,
            host_caps: 0xFF,
            host_caps2: 0xFF,
            features: FeatureSet::decode(&[0xFF; 16]),
        };
        let on = apply_live(welcome, &all);
        assert_eq!(on.0, HOST_CAP_CLIPBOARD | 0x04 | 0x08 | 0x10);
        assert_eq!(on.1, HOST_CAP2_SCROLL | 0x02);
        assert_eq!(on.2, fixed.with(45).with(46));
        assert_eq!(apply_live(on, &SessionCaps::default()), welcome);
    }

    /// Every capability constant, grouped by the wire byte it is a bit of. Two features on
    /// one bit is a host advertising one and being read as the other, which no peer can
    /// report — so the tables are the wire's own record of what each byte spends.
    const CAP_TABLES: &[(&str, &[(&str, u8)])] = &[
        (
            "video_caps",
            &[
                ("VIDEO_CAP_10BIT", VIDEO_CAP_10BIT),
                ("VIDEO_CAP_HDR", VIDEO_CAP_HDR),
                ("VIDEO_CAP_444", VIDEO_CAP_444),
                ("VIDEO_CAP_HOST_TIMING", VIDEO_CAP_HOST_TIMING),
                ("VIDEO_CAP_PROBE_SEQ", VIDEO_CAP_PROBE_SEQ),
                ("VIDEO_CAP_STREAMED_AU", VIDEO_CAP_STREAMED_AU),
                ("VIDEO_CAP_CHACHA20", VIDEO_CAP_CHACHA20),
                ("VIDEO_CAP_MULTI_SLICE", VIDEO_CAP_MULTI_SLICE),
            ],
        ),
        (
            "client_caps",
            &[
                ("CLIENT_CAP_CURSOR", CLIENT_CAP_CURSOR),
                // Retired: older clients still set it, so the bit stays spent.
                ("retired CLIENT_CAP_PHASE_LOCK", 0x02),
                ("CLIENT_CAP_AUDIO_RED", CLIENT_CAP_AUDIO_RED),
                ("CLIENT_CAP_PAD_AUDIO", CLIENT_CAP_PAD_AUDIO),
                ("CLIENT_CAP_AUDIO_HIRES", CLIENT_CAP_AUDIO_HIRES),
                ("CLIENT_CAP_KEEP_HOST_AUDIO", CLIENT_CAP_KEEP_HOST_AUDIO),
                // Retired: older clients still set it, so the bit stays spent.
                ("retired CLIENT_CAP_EXT", 0x40),
                ("CLIENT_CAP_PYROWAVE_ONLY_444", CLIENT_CAP_PYROWAVE_ONLY_444),
            ],
        ),
        (
            "host_caps",
            &[
                ("HOST_CAP_GAMEPAD_STATE", HOST_CAP_GAMEPAD_STATE),
                ("HOST_CAP_CLIPBOARD", HOST_CAP_CLIPBOARD),
                ("HOST_CAP_TEXT_INPUT", HOST_CAP_TEXT_INPUT),
                ("HOST_CAP_CURSOR", HOST_CAP_CURSOR),
                ("HOST_CAP_PEN", HOST_CAP_PEN),
                ("HOST_CAP_AUDIO_RED", HOST_CAP_AUDIO_RED),
                ("HOST_CAP_PAD_AUDIO", HOST_CAP_PAD_AUDIO),
                ("HOST_CAP_AUDIO_HIRES", HOST_CAP_AUDIO_HIRES),
            ],
        ),
        (
            "host_caps2",
            &[
                ("HOST_CAP2_REPEAT_MARK", HOST_CAP2_REPEAT_MARK),
                ("HOST_CAP2_TOUCH", HOST_CAP2_TOUCH),
                ("HOST_CAP2_EXT", HOST_CAP2_EXT),
                ("HOST_CAP2_SCROLL", HOST_CAP2_SCROLL),
                ("HOST_CAP2_RAMP", HOST_CAP2_RAMP),
                ("HOST_CAP2_DELIVERY", HOST_CAP2_DELIVERY),
                ("HOST_CAP2_INPUT_EDGES", HOST_CAP2_INPUT_EDGES),
            ],
        ),
        (
            "video_codecs",
            &[
                ("CODEC_H264", CODEC_H264),
                ("CODEC_HEVC", CODEC_HEVC),
                ("CODEC_AV1", CODEC_AV1),
                ("CODEC_PYROWAVE", CODEC_PYROWAVE),
            ],
        ),
    ];

    /// Within a byte, each constant is one bit and no bit is spent twice. A peer reads a byte
    /// it did not write, so a collision is silent on both ends.
    #[test]
    fn cap_bytes_are_distinct_single_bits() {
        for (byte, consts) in CAP_TABLES {
            let mut taken = 0u8;
            for (name, bit) in *consts {
                assert_eq!(bit.count_ones(), 1, "{byte}: {name} is not a single bit");
                assert_eq!(
                    taken & bit,
                    0,
                    "{byte}: {name} = {bit:#04x} is already taken"
                );
                taken |= bit;
            }
        }
    }

    /// The tables above cover every constant declared under these prefixes. Reads this
    /// source at compile time, so a bit added without a table entry fails here by name.
    /// A prefix nobody tables is a whole new byte and wants its own table and its own line.
    #[test]
    fn every_cap_constant_is_tabled() {
        let prefixes = [
            "VIDEO_CAP_",
            "CLIENT_CAP_",
            "HOST_CAP_",
            "HOST_CAP2_",
            "CODEC_",
        ];
        for line in include_str!("caps.rs").lines() {
            let Some(name) = line
                .strip_prefix("pub const ")
                .and_then(|rest| rest.split(':').next())
            else {
                continue;
            };
            if !prefixes.iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let tabled = CAP_TABLES
                .iter()
                .any(|(_, cs)| cs.iter().any(|(n, _)| *n == name));
            assert!(tabled, "{name} is missing from the capability tables");
        }
    }

    #[test]
    fn host_cap_clipboard_bit_is_distinct_and_survives_server_hello() {
        assert_ne!(HOST_CAP_CLIPBOARD, HOST_CAP_GAMEPAD_STATE);
        let mut w = Welcome {
            mode: Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 0,
                max_data_per_block: 1024,
            },
            shard_payload: 1024,
            frames: 0,
            compositor: CompositorPref::Auto,
            gamepad: GamepadPref::Auto,
            bitrate_kbps: 0,
            bit_depth: 8,
            color: ColorInfo::SDR_BT709,
            chroma_format: CHROMA_IDC_420,
            audio_channels: 2,
            codec: Codec::H265,
            host_caps: HOST_CAP_GAMEPAD_STATE | HOST_CAP_CLIPBOARD,
            mgmt_port: 0,
            grants: GRANT_ALL,
            expires_in_secs: 0,
            audio_codec: AUDIO_CODEC_OPUS,
            audio_rate_hz: SAMPLE_RATE_HZ,
            audio_bits: BITS_16,
            audio_frame_us: 0,
            host_caps2: 0,
            audio_layout: 0,
        };
        let round = |welcome: Welcome| {
            let sh = ServerHello {
                rollover: None,
                vr: None,
                welcome,
                session_id: [0; 16],
                clock_origin_ns: 0,
                suite: None,
                features: Default::default(),
                profile: None,
                screen: None,
                picture: None,
                role: None,
            };
            ServerHello::from_body(&sh.fields().into_body())
                .unwrap()
                .welcome
        };
        let got = round(w);
        assert_eq!(got.host_caps & HOST_CAP_CLIPBOARD, HOST_CAP_CLIPBOARD);
        assert_eq!(
            got.host_caps & HOST_CAP_GAMEPAD_STATE,
            HOST_CAP_GAMEPAD_STATE
        );
        w.host_caps = HOST_CAP_GAMEPAD_STATE;
        assert_eq!(round(w).host_caps & HOST_CAP_CLIPBOARD, 0);
    }

    #[test]
    fn pad_audio_cap_bits_are_distinct() {
        assert_eq!(CLIENT_CAP_PAD_AUDIO & CLIENT_CAP_CURSOR, 0);
        assert_eq!(
            HOST_CAP_PAD_AUDIO
                & (HOST_CAP_GAMEPAD_STATE
                    | HOST_CAP_CLIPBOARD
                    | HOST_CAP_TEXT_INPUT
                    | HOST_CAP_CURSOR
                    | HOST_CAP_PEN),
            0
        );
        assert_eq!(CLIENT_CAP_PAD_AUDIO.count_ones(), 1);
        assert_eq!(HOST_CAP_PAD_AUDIO.count_ones(), 1);
    }

    #[test]
    fn keep_host_audio_cap_bit_is_distinct() {
        assert_eq!(
            CLIENT_CAP_KEEP_HOST_AUDIO
                & (CLIENT_CAP_CURSOR
                    | CLIENT_CAP_AUDIO_RED
                    | CLIENT_CAP_PAD_AUDIO
                    | CLIENT_CAP_AUDIO_HIRES),
            0
        );
        assert_eq!(CLIENT_CAP_KEEP_HOST_AUDIO.count_ones(), 1);
    }

    /// A preference writes back the byte it was read from: none, a codec, or the byte as sent.
    #[test]
    fn a_codec_preference_keeps_its_byte() {
        for byte in 0..=u8::MAX {
            assert_eq!(CodecPreference::from_byte(byte).bits(), byte, "{byte:#04x}");
        }
        assert_eq!(CodecPreference::from_byte(0), CodecPreference::None);
        for codec in Codec::ALL {
            let read = CodecPreference::from_byte(codec.bit());
            assert_eq!(read, CodecPreference::Known(*codec));
        }
        for byte in [CODEC_H264 | CODEC_AV1, 0x10, 0xFF] {
            let read = CodecPreference::from_byte(byte);
            assert_eq!(read, CodecPreference::Unknown(byte), "{byte:#04x}");
        }
    }

    /// The cross-language contract; the Swift and Android clients replay the same file.
    #[test]
    fn codec_vectors() {
        let raw = include_str!("../../../../../clients/shared/codec-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let rows = file["codecs"].as_array().expect("codecs");
        let constants = [CODEC_H264, CODEC_HEVC, CODEC_AV1, CODEC_PYROWAVE];
        assert_eq!(rows.len(), Codec::ALL.len());
        assert_eq!(rows.len(), constants.len());
        for ((row, codec), constant) in rows.iter().zip(Codec::ALL).zip(constants) {
            let bit = row["bit"].as_u64().unwrap() as u8;
            assert_eq!((codec.bit(), constant), (bit, bit), "{row}");
            assert_eq!(Codec::from_bit(bit), Some(*codec), "{row}");
            assert_eq!(codec.as_str(), row["name"].as_str().unwrap(), "{row}");
            assert_eq!(codec.label(), row["label"].as_str().unwrap(), "{row}");
            let side = u64::from(codec.max_dimension());
            assert_eq!(side, row["max_dimension"].as_u64().unwrap(), "{row}");
            assert_eq!(Codec::from_name(codec.as_str()), Some(*codec), "{row}");
            for alias in row["aliases"].as_array().unwrap() {
                let alias = alias.as_str().unwrap();
                assert_eq!(Codec::from_name(alias), Some(*codec), "{alias}");
            }
        }
        // A byte no row has is no codec, and a peer that sends one is read as HEVC.
        for byte in 0..=u8::MAX {
            if !rows
                .iter()
                .any(|row| row["bit"].as_u64() == Some(u64::from(byte)))
            {
                assert_eq!(Codec::from_bit(byte), None, "{byte:#04x}");
                assert_eq!(Codec::from_peer_bit(byte), Codec::H265, "{byte:#04x}");
            }
        }
    }

    #[test]
    fn resolve_codec_canonicalizes_a_multi_bit_preference() {
        // A peer may stuff its capability mask into `preferred`. The result must still be
        // one bit of the shared set; echoing the mask folds to HEVC and can pick a codec
        // the client cannot decode.
        assert_eq!(
            resolve_codec(
                CODEC_H264,
                CODEC_H264 | CODEC_AV1,
                CodecPreference::from_byte(CODEC_H264 | CODEC_AV1)
            ),
            Some(Codec::H264)
        );
        let got = resolve_codec(
            CODEC_H264 | CODEC_HEVC | CODEC_AV1,
            CODEC_H264 | CODEC_HEVC | CODEC_AV1,
            CodecPreference::from_byte(CODEC_AV1 | CODEC_HEVC),
        )
        .unwrap()
        .bit();
        assert_eq!(got.count_ones(), 1);
        assert_ne!(got & (CODEC_AV1 | CODEC_HEVC), 0);
    }

    /// A rate stored for PyroWave is Automatic once the host lands on another codec; every
    /// other pairing keeps what the player asked.
    #[test]
    fn a_pyrowave_offer_that_lands_elsewhere_is_automatic() {
        let both = CODEC_HEVC | CODEC_PYROWAVE;
        let rate = |asked, preferred, codecs, negotiated| {
            session_bitrate_kbps(
                asked,
                CodecPreference::from_byte(preferred),
                codecs,
                negotiated,
            )
        };
        for landed in [CODEC_H264, CODEC_HEVC, CODEC_AV1] {
            assert_eq!(rate(20_000, CODEC_PYROWAVE, both, landed), 0);
        }
        assert_eq!(rate(20_000, CODEC_PYROWAVE, both, CODEC_PYROWAVE), 20_000);
        assert_eq!(rate(0, CODEC_PYROWAVE, both, CODEC_PYROWAVE), 0);
        // PyroWave preferred but never advertised: the client kept the player's rate for the
        // H.26x it falls back to.
        assert_eq!(rate(80_000, CODEC_PYROWAVE, CODEC_HEVC, CODEC_HEVC), 80_000);
        // Another preference, or none: nothing was stored for PyroWave.
        assert_eq!(rate(80_000, CODEC_AV1, both, CODEC_HEVC), 80_000);
        assert_eq!(rate(80_000, 0, both, CODEC_HEVC), 80_000);
    }

    /// The session's colour keeps the HDR verdict's code points and takes the encoder's range.
    #[test]
    fn session_colour_takes_the_encoders_range() {
        assert_eq!(ColorInfo::for_session(false, true), ColorInfo::SDR_BT709);
        assert_eq!(
            ColorInfo::for_session(false, false),
            ColorInfo::SDR_BT709_STUDIO
        );
        assert_eq!(
            ColorInfo::for_session(true, true),
            ColorInfo::HDR10_BT2020_PQ
        );
        let studio_hdr = ColorInfo::for_session(true, false);
        assert_eq!(studio_hdr.full_range, 0);
        assert_eq!(
            studio_hdr.cicp()[..3],
            ColorInfo::HDR10_BT2020_PQ.cicp()[..3]
        );
    }
}

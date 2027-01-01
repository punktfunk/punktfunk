//! The control stream's messages after the handshake. Their wire form is [`super::v2::msg`]; a
//! peer skips a frame type it does not know.
//!
//! Clipboard: `design/clipboard-and-file-transfer.md`. Shard grow/shrink:
//! `design/shard-payload-reneg.md`.

#[cfg(doc)]
use super::{clock_offset_ns, Hello};
use crate::config::Mode;

/// `client → host`: switch display mode without reconnecting.
/// Host answers [`Reconfigured`]. On accept it rebuilds output + encoder; the
/// data plane is unchanged. The first new-mode frame is an IDR with in-band
/// parameter sets — that is all a decoder needs.
///
/// `exclude_codecs` non-zero is a codec ask instead, and `mode` and `view` are ignored: drop
/// these `CODEC_*` bits and stream on in another codec, from a new epoch. Only under
/// [`FEATURE_FORMAT_EPOCH`](super::v2::registry::FEATURE_FORMAT_EPOCH).
///
/// `hdr` set is an HDR ask instead, and `mode` and `view` are ignored: `false` streams on in
/// SDR, `true` in what the connect asked for, from a new epoch. Only under
/// [`FEATURE_HDR_ASK`](super::v2::registry::FEATURE_HDR_ASK): an older host reads a mode switch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reconfigure {
    pub mode: Mode,
    pub exclude_codecs: u8,
    pub hdr: Option<bool>,
    /// The size the client shows the picture at, when smaller than `mode`: the host builds the
    /// display at `mode` and scales the picture to `view` before encoding. `None` keeps the
    /// view in force while the size stays, else encodes `mode`; a view the size of `mode`
    /// clears it.
    pub view: Option<(u32, u32)>,
    /// What became of the size the picture has on the client's glass.
    pub display_mm: DisplaySize,
    /// What became of the size of the whole monitor the picture is on
    /// ([`ClientHello::monitor_mm`](super::v2::hello::ClientHello::monitor_mm)). A window that
    /// moved to another monitor states the new one.
    pub monitor_mm: DisplaySize,
}

/// What a mode request says of the size its picture has on the client's glass. The host
/// scales its desktop for that size, so a picture that changed size or moved to another
/// screen says so; another mode on the same glass does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplaySize {
    /// The picture is as large as before: the host keeps the size the session holds.
    #[default]
    Kept,
    /// The picture is on glass the client can't measure: the host forgets the size it holds.
    Unknown,
    /// The picture's size at the asked mode, in millimetres, width then height.
    Mm(u16, u16),
}

impl DisplaySize {
    /// A picture that changed size: `mm` when the client measured it, else unknown.
    pub fn changed(mm: Option<(u16, u16)>) -> Self {
        match mm {
            Some((w, h)) if w > 0 && h > 0 => Self::Mm(w, h),
            _ => Self::Unknown,
        }
    }

    /// The size the host holds from here on: `None` keeps the one it has, `Some(None)` is
    /// no size.
    pub fn held(self) -> Option<Option<(u16, u16)>> {
        match self {
            Self::Kept => None,
            Self::Unknown => Some(None),
            Self::Mm(w, h) => Some(Some((w, h))),
        }
    }
}

/// `host → client` answer to [`Reconfigure`]. `accepted = false`: request
/// rejected (encoder limits); `mode` is the still-active one. `true`: `mode`
/// is being switched to live. `exclude_codecs` echoes a codec ask and `hdr` an HDR ask; `0` and
/// `None` answer a mode switch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reconfigured {
    pub accepted: bool,
    pub mode: Mode,
    pub exclude_codecs: u8,
    pub hdr: Option<bool>,
}

/// `host → client`: sealed shard payload changes mid-session
/// (`design/shard-payload-reneg.md`). Only to a client whose
/// [`Hello::max_shard_payload`] advertised per-frame geometry, never above that
/// ceiling. Shrink: packetizer may re-key at the next AU; [`ShardPayloadAck`] is
/// telemetry. Grow: no sealed datagram above the OLD size until the ack — the
/// ack is the gate. No `effective_frame_index`: each packet carries `shard_bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardPayloadChanged {
    /// Even, within the client's advertised bounds.
    pub shard_payload: u16,
}

/// `client → host` answer to [`ShardPayloadChanged`]. Out-of-bounds is dropped
/// with no ack — silence must not read as a granted grow. Echoed value is the
/// grant for a pending grow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShardPayloadAck {
    pub shard_payload: u16,
}

/// What the host knows about its end of the path, from its `StreamConfig`. `0` means the OS
/// did not say, never "none".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostLink {
    /// `0` unknown, `1` Ethernet, `2` Wi-Fi, `3` other.
    pub iface_kind: u8,
    pub link_mbps: u32,
    /// The data socket's granted send buffer.
    pub sndbuf_kb: u32,
    /// What the host's operator pinned ([`StreamConfig::host_forced_shape`](crate::quic::v2::msg::StreamConfig::host_forced_shape)).
    pub forced_shape: u8,
}

impl HostLink {
    pub fn of(cfg: &crate::quic::v2::msg::StreamConfig) -> HostLink {
        HostLink {
            iface_kind: cfg.host_iface_kind,
            link_mbps: cfg.host_link_mbps,
            sndbuf_kb: cfg.host_sndbuf_kb,
            forced_shape: cfg.host_forced_shape,
        }
    }

    /// The host's port as [`LinkFacts`](crate::quic::LinkFacts).
    pub fn facts(&self) -> crate::quic::LinkFacts {
        crate::quic::LinkFacts {
            kind: self.iface_kind,
            mbps: self.link_mbps,
        }
    }
}

pub use crate::transport::{
    IFACE_KIND_ETHERNET, IFACE_KIND_OTHER, IFACE_KIND_UNKNOWN, IFACE_KIND_WIFI,
};

/// `client → host`: retarget encoder bitrate without
/// reconnecting. Host clamps like [`Hello::bitrate_kbps`] (`0` → default),
/// answers [`BitrateChanged`], and retargets in place. Automatic-bitrate
/// clients send this; silence (unknown type) disables the controller.
///
/// Toward a host that decides the rate no controller runs, and only the user's choice goes out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetBitrate {
    pub bitrate_kbps: u32,
    /// `Some(true)`: the user chose this rate, `0` for Automatic. A controller's ask leaves it
    /// out.
    pub by_user: Option<bool>,
}

/// `host → client`: the video rate in force and what sets it, each time either changes. Only
/// from a host that decides the rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RateLine {
    /// A [`RateReason`]. A code this build does not know leaves the rate to be shown alone.
    pub code: u8,
    pub bitrate_kbps: u32,
    /// Lost packets per million sent, with [`RateReason::LinkLoses`].
    pub loss_ppm: u32,
}

impl RateLine {
    pub fn reason(&self) -> Option<RateReason> {
        RateReason::ALL.into_iter().find(|r| *r as u8 == self.code)
    }
}

/// What sets the video rate, as the host sees it: [`RateLine::code`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RateReason {
    /// The client sends no frame reports.
    NoReports = 1,
    /// The link carries less than the smallest frames of the mode need.
    LinkBelowMode = 2,
    /// The host sends its frames late.
    HostLate = 3,
    /// Frames take longer and longer over the link.
    LinkBehind = 4,
    /// The link loses packets: [`RateLine::loss_ppm`] of them.
    LinkLoses = 5,
    /// The encoder takes longer than a refresh interval per frame.
    EncoderSlow = 6,
    /// The decoder takes longer than a refresh interval per frame.
    DecoderSlow = 7,
    /// The picture fills no more than it gets.
    PictureFull = 8,
    /// The link's budget is the smallest.
    Link = 9,
    /// The encoder's budget is the smallest.
    Encoder = 10,
    /// The decoder's budget is the smallest.
    Decoder = 11,
    /// The mode's upper bound is the smallest.
    Mode = 12,
    /// The user fixed a rate the link can't hold.
    FixedLink = 13,
    /// The user fixed a rate the encoder can't hold.
    FixedEncoder = 14,
    /// The user fixed a rate the decoder can't hold.
    FixedDecoder = 15,
}

impl RateReason {
    pub(crate) const ALL: [RateReason; 15] = [
        RateReason::NoReports,
        RateReason::LinkBelowMode,
        RateReason::HostLate,
        RateReason::LinkBehind,
        RateReason::LinkLoses,
        RateReason::EncoderSlow,
        RateReason::DecoderSlow,
        RateReason::PictureFull,
        RateReason::Link,
        RateReason::Encoder,
        RateReason::Decoder,
        RateReason::Mode,
        RateReason::FixedLink,
        RateReason::FixedEncoder,
        RateReason::FixedDecoder,
    ];
}

/// `host → client`: how busy the whole host is, each time a figure changes. A figure the host
/// can't measure leaves its tag out.
pub use crate::hud::HostLoad;

/// Why an ack is short of what was asked: [`BitrateChanged::reason`],
/// toward a client whose `ClientHello` set
/// [`EXT_ABR_ACK_REASON`](super::EXT_ABR_ACK_REASON) in its `abr_features`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckReason {
    /// Nothing on the host held the rate down. A request past the host's
    /// absolute rate bound still reads as granted: that constant bounds the
    /// absurd, not the link.
    Granted,
    /// The encoder holds the rate: the driver or the codec level applied less than
    /// the ask, full frames at a higher rate would not fit the frame interval, or too
    /// few have come since the rate moved to say. Also the reason on a rate the host
    /// moved to itself for that.
    EncoderLimit,
    /// The climb is refused for now: encode is behind the frame cadence, or the stream
    /// has filled no frame of its rate for two seconds. A GPU fact, not a rate the
    /// encoder cannot hold.
    Cadence,
    /// The host divided a shared path between sessions.
    Governor,
    /// PyroWave at an explicit rate: the pin is not negotiable.
    Pinned,
}

impl AckReason {
    pub(crate) fn to_wire(self) -> u8 {
        match self {
            AckReason::Granted => 0,
            AckReason::EncoderLimit => 1,
            AckReason::Cadence => 2,
            AckReason::Governor => 3,
            AckReason::Pinned => 4,
        }
    }

    /// `None` for a code this build does not know: the ack still stands, and
    /// the client falls back to reading a short one as an encoder limit.
    pub(crate) fn from_wire(b: u8) -> Option<AckReason> {
        Some(match b {
            0 => AckReason::Granted,
            1 => AckReason::EncoderLimit,
            2 => AckReason::Cadence,
            3 => AckReason::Governor,
            4 => AckReason::Pinned,
            _ => return None,
        })
    }
}

/// `host → client` answer to [`SetBitrate`]: the clamped configured rate.
/// In-place retarget has no IDR; a rebuild switches on the next frame (IDR).
/// No answer ⇒ an old host that does not renegotiate bitrate.
///
/// The host adds the [`AckReason`] only for a client whose `ClientHello` set
/// [`EXT_ABR_ACK_REASON`](super::EXT_ABR_ACK_REASON) in its `abr_features`. `reason: None` is
/// what an older host sends and what this host sends to a client that did not ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitrateChanged {
    pub bitrate_kbps: u32,
    pub reason: Option<AckReason>,
}

/// `host → client`, unsolicited: capture+encoder rebuilt in place; nothing
/// flowed for `gap_ms`. Host-local — no packet lost — but a 750 ms ABR
/// window straddling the rebuild looks like congestion.
///
/// A duration, never an instant: host and client clocks are not one domain.
/// The client anchors the gap to its own receive time; `gap_ms` is log
/// evidence, not an input to the arithmetic.
///
/// Fire-and-forget, and only after a rebuild that succeeded. Failure of
/// eviction recovery ends the session (reconnect re-baselines). A failed
/// mode-switch keeps the old mode and does not announce that stall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineGap {
    pub gap_ms: u32,
}

/// `client → host`: bandwidth probe. Host bursts
/// [`crate::packet::FLAG_PROBE`] AUs at `target_kbps` for `duration_ms`
/// beside the video it is already sending, then replies [`ProbeResult`].
/// So the reading is headroom, not an idle link. Host clamps both fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeRequest {
    pub target_kbps: u32,
    pub duration_ms: u32,
}

/// `host → client`: probe burst finished. Splits host-side drops (send
/// buffer; raise `net.core.wmem_max`) from link loss. Client computes:
///
/// - link loss  = `(wire_packets_sent − received) / wire_packets_sent`
/// - host drop  = `send_dropped / (wire_packets_sent + send_dropped)`
/// - throughput = `received_wire_bytes * 8 / duration_ms`
///
/// Packet-level (not reassembled AUs) so the figure degrades past FEC
/// instead of dropping to zero at the budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeResult {
    pub bytes_sent: u64,
    pub packets_sent: u32,
    pub duration_ms: u32,
    /// Packets the kernel accepted. `0` from a pre-wire-stats host.
    pub wire_packets_sent: u32,
    /// Packets not handed to the kernel (send buffer full).
    pub send_dropped: u32,
}

/// `client → host`: a [`ProbeRequest`] with a shape. `burst_hz` `0` is the smooth train a
/// plain request sends; otherwise every `1/burst_hz` the host releases `rate/burst_hz`
/// bytes in `group_bytes` groups on a `group_rate_kbps` clock (`0` = line rate) — what
/// video does, or what a paced clock would. Same clamps and spacing as the plain
/// request, answered by the same [`ProbeResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeShaped {
    pub target_kbps: u32,
    pub duration_ms: u32,
    pub burst_hz: u16,
    pub group_bytes: u32,
    pub group_rate_kbps: u32,
}

impl From<ProbeRequest> for ProbeShaped {
    /// The smooth train, unshaped.
    fn from(r: ProbeRequest) -> ProbeShaped {
        ProbeShaped {
            target_kbps: r.target_kbps,
            duration_ms: r.duration_ms,
            burst_hz: 0,
            group_bytes: 0,
            group_rate_kbps: 0,
        }
    }
}

/// `client → host`: one round of the wall-clock skew
/// handshake. Client stamps `t1_ns`; host answers [`ClockEcho`]. A few
/// rounds estimate host−client offset so AU `pts_ns` latency is meaningful
/// across machines. An old host ignores it; the client times out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockProbe {
    pub t1_ns: u64,
}

/// `host → client` answer to [`ClockProbe`]. `t2_ns`/`t3_ns` are host
/// receive/send; `t1_ns` is echoed. With client receive `t4`:
/// offset = ((t2−t1)+(t3−t4))/2, RTT = (t4−t1)−(t3−t2). See [`clock_offset_ns`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockEcho {
    pub t1_ns: u64,
    pub t2_ns: u64,
    pub t3_ns: u64,
}

/// A window's shard loss from its session-stat deltas, ppm: each data shard that never
/// arrived, once.
///
/// `recovered − late` is what parity rebuilt: a late shard was rebuilt early and then
/// arrived, which is reorder, not loss (saturating, so a straddling window cannot go
/// negative). `holes` is what no parity rebuilt. A block either rebuilt or kept its
/// holes, so the two never meet. Lost parity is not counted. Loss = lost / (received +
/// lost), capped at 1e6.
pub fn window_loss_ppm(recovered: u64, late: u64, holes: u64, received: u64) -> u32 {
    let lost = recovered.saturating_sub(late).saturating_add(holes);
    let denom = received.saturating_add(lost);
    let ppm = lost
        .saturating_mul(1_000_000)
        .checked_div(denom)
        .unwrap_or(0) as u32;
    ppm.min(1_000_000)
}

/// A window's `(loss_ppm, dead_ppm)` ([`v2::dgram::Feedback`](super::v2::dgram::Feedback)):
/// [`window_loss_ppm`] over the holes partial frames went up with, and what the `dead`
/// holes of frames that died add to it.
pub fn window_report_ppm(
    recovered: u64,
    late: u64,
    holes: u64,
    dead: u64,
    received: u64,
) -> (u32, u32) {
    let loss = |holes| window_loss_ppm(recovered, late, holes, received);
    let loss_ppm = loss(holes);
    (
        loss_ppm,
        loss(holes.saturating_add(dead)).saturating_sub(loss_ppm),
    )
}

// Shared clipboard & file transfer (`design/clipboard-and-file-transfer.md`).
// Control, state and offer ride the control stream; fetch and its header ride a
// per-transfer stream, never dispatched by control loops.

/// Absent ⇒ files are filtered from offers in both directions.
pub const CLIP_FLAG_FILES: u8 = 0x01;

/// Always set while enabled unless a future direction limit clears it.
pub const CLIP_POLICY_TEXT: u8 = 0x01;
/// Cleared by operator `no-files` / `text-only`.
pub const CLIP_POLICY_FILES: u8 = 0x02;

pub const CLIP_REASON_OK: u8 = 0;
/// No working clipboard backend for this session type.
pub const CLIP_REASON_BACKEND_UNAVAILABLE: u8 = 1;
/// Another client took the single per-desktop clipboard binding.
pub const CLIP_REASON_TAKEN_OVER: u8 = 2;
pub const CLIP_REASON_POLICY_DISABLED: u8 = 3;
/// Enabled, but host policy forbids file transfer.
pub const CLIP_REASON_NO_FILES: u8 = 4;
/// Distinct from [`CLIP_REASON_POLICY_DISABLED`]: host allows clipboard,
/// this device's grants do not (`GRANT_CLIPBOARD`).
pub const CLIP_REASON_NOT_PERMITTED: u8 = 5;

/// Data chunks follow until FIN.
pub const CLIP_FETCH_OK: u8 = 0;
/// `seq` is no longer current. Paste nothing rather than wrong data. No chunks.
pub const CLIP_FETCH_STALE: u8 = 1;
/// Format/index not available. No chunks.
pub const CLIP_FETCH_UNAVAILABLE: u8 = 2;
/// Policy/cap denies this fetch. No chunks.
pub const CLIP_FETCH_DENIED: u8 = 3;

pub const CLIP_MAX_KINDS: usize = 16;
pub const CLIP_MAX_MIME: usize = 128;
/// Not a file fetch (a whole non-file format, or the file manifest).
pub const CLIP_FILE_INDEX_NONE: u32 = u32::MAX;

/// One advertised clipboard format. Bytes never ride here — they cross on a
/// fetch stream only when the destination pastes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipKind {
    /// Portable wire MIME. ≤ [`CLIP_MAX_MIME`] bytes; longer is rejected on decode.
    pub mime: String,
    /// Best-effort size in bytes; `0` = unknown (streaming provider).
    pub size_hint: u64,
}

/// `client → host` ([`MSG_CLIP_CONTROL`]): flip shared clipboard for this
/// session. Nothing clipboard-related happens until `enabled: true` arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipControl {
    pub enabled: bool,
    /// [`CLIP_FLAG_FILES`] plus reserved bits for future direction limits.
    pub flags: u8,
}

/// `host → client` ([`MSG_CLIP_STATE`]): ack a [`ClipControl`] and push
/// unsolicited policy/backend updates. Client surfaces `reason`/`policy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipState {
    pub enabled: bool,
    pub policy: u8,
    pub reason: u8,
}

/// Symmetric ([`MSG_CLIP_OFFER`]): format list only. A new offer replaces the
/// previous; `seq` lets the holder reject stale fetches. Files are one
/// `application/x-punktfunk-files` kind — the list is fetched, never inlined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipOffer {
    /// Monotonic per sender; newest wins.
    pub seq: u32,
    pub kinds: Vec<ClipKind>,
}

/// `requester → holder` ([`MSG_CLIP_FETCH`], fetch stream only): first message
/// on a per-transfer bi-stream, naming which format of `seq` to pull.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipFetch {
    /// Holder answers [`CLIP_FETCH_STALE`] if this is no longer current.
    pub seq: u32,
    /// File index, or [`CLIP_FILE_INDEX_NONE`] for a non-file format / the manifest.
    pub file_index: u32,
    pub mime: String,
}

/// `holder → requester` ([`MSG_CLIP_FETCH_HDR`], fetch stream only). When
/// `status` is not [`CLIP_FETCH_OK`], no chunks follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipFetchHdr {
    pub status: u8,
    /// Bytes that will follow; `0` = unknown (streaming — FIN ends it).
    pub total_size: u64,
}

/// Bytes [`FilePut::name`] may have: a file's name, or its path inside a dropped folder.
pub const FILE_NAME_MAX: usize = 1024;
/// Components that path may have.
pub const FILE_PATH_PARTS_MAX: usize = 32;
/// Files one send may hold.
pub const FILE_SEND_MAX: u32 = 10_000;

/// The file may come, or it landed.
pub const FILE_OK: u8 = 0;
/// The device does not hold the Clipboard right.
pub const FILE_NOT_PERMITTED: u8 = 1;
/// The host's setting does not take files.
pub const FILE_OFF: u8 = 2;
/// Nobody is signed in on the streamed desktop, so no folder is theirs.
pub const FILE_NOBODY: u8 = 3;
/// The disk has no room for the rest of the send.
pub const FILE_NO_ROOM: u8 = 4;
/// The name names nothing the host can create.
pub const FILE_BAD_NAME: u8 = 5;
/// The send holds more than [`FILE_SEND_MAX`] files.
pub const FILE_TOO_MANY: u8 = 6;
/// The host couldn't write the file.
pub const FILE_FAILED: u8 = 7;
/// The host is older than file sends. The client says it of a host; no host sends it.
pub const FILE_HOST_OLD: u8 = 0xFF;

/// `client → host` ([`MSG_FILE_PUT`], transfer stream only): the first frame of a stream that
/// carries one file of a send. The bytes follow the host's first [`FileAnswer`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePut {
    /// The send the file belongs to. The client counts sends from 1 in a session.
    pub send: u32,
    /// Files in the send, at most [`FILE_SEND_MAX`].
    pub count: u32,
    /// Bytes of this file. The stream carries exactly as many, then FIN.
    pub size: u64,
    /// Bytes of this file and every later one of the send, for the host's check of the disk.
    pub rest: u64,
    /// The file's name, or its path inside a dropped folder, `/` between components. At most
    /// [`FILE_NAME_MAX`] bytes; the host makes it safe and may change it.
    pub name: String,
}

/// `host → client` ([`MSG_FILE_ANSWER`], transfer stream only). The first says whether the
/// bytes may come; a status other than [`FILE_OK`] ends the stream. The second follows the
/// last byte and says where the file is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileAnswer {
    pub status: u8,
    /// Second answer: the name the file landed under, a path for one from a dropped folder.
    pub name: String,
    /// Second answer: the name of the folder it landed in, for a person to read.
    pub folder: String,
}

/// The kind a copy of files announces in a [`ClipOffer`]. Nothing fetches it: the other side
/// asks for the list and for each file with [`FileAsk`].
pub const CLIP_MIME_FILES: &str = "application/x-punktfunk-files";

/// [`FileAsk::what`]: the entries of the folder at `path`, or with no path the copied items.
/// cbindgen:ignore
pub const FILE_ASK_LIST: u8 = 0;
/// [`FileAsk::what`]: the bytes of the file at `path`, from `offset` to its end.
/// cbindgen:ignore
pub const FILE_ASK_READ: u8 = 1;

/// [`FileEntry::kind`].
/// cbindgen:ignore
pub const FILE_KIND_FILE: u8 = 0;
/// cbindgen:ignore
pub const FILE_KIND_FOLDER: u8 = 1;

/// Entries one folder's list may hold. A folder with more is not listed.
/// cbindgen:ignore
pub const FILE_LIST_MAX: usize = 100_000;

/// Transfer stream, first frame ([`MSG_FILE_ASK`]): one question about the files of the
/// copy `seq` announced. A device asks on its file connection and reads the answer on the
/// same stream. A host asks on the session's connection, and the device answers on a stream
/// it opens on its file connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileAsk {
    /// A host's ask: the number its answer carries. A device's ask leaves it 0.
    pub ask: u32,
    /// The offer the files belong to.
    pub seq: u32,
    /// [`FILE_ASK_LIST`] or [`FILE_ASK_READ`].
    pub what: u8,
    /// A copied item's name, then the names below it, `/` between them. At most
    /// [`FILE_NAME_MAX`] bytes.
    pub path: String,
    /// [`FILE_ASK_READ`]: the first byte wanted.
    pub offset: u64,
}

/// Transfer stream ([`MSG_FILE_TELL`]): the answer to a [`FileAsk`]. After
/// [`CLIP_FETCH_OK`] a list follows as [`FileEntry`] frames and a file as its bytes, each
/// until FIN. Any other status ends the stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileTell {
    /// The asking host's number. 0 in a host's answer.
    pub ask: u32,
    /// A `CLIP_FETCH_*` status.
    pub status: u8,
    /// [`FILE_ASK_READ`]: the bytes that follow.
    pub size: u64,
}

/// Transfer stream ([`MSG_FILE_ENTRY`]): one entry of a list. Links are not listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEntry {
    /// One name, as the holder's disk has it. The asker makes it safe before it creates
    /// anything under it.
    pub name: String,
    /// [`FILE_KIND_FILE`] or [`FILE_KIND_FOLDER`].
    pub kind: u8,
    /// A file's bytes.
    pub size: u64,
    /// When it was last changed, in seconds since 1970. 0 when the holder can't say.
    pub modified: u64,
}

/// `client → host` ([`MSG_DRAG_ASK`]): the pointer left the stream with a button held.
/// The host looks whether files are being dragged there and answers with one
/// [`DragFiles`]. The pointer's place is as in an absolute mouse motion: `x`, `y` in
/// pixels of a surface `width` by `height`, on the session's screen `screen`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragAsk {
    /// The client's number for this ask, counted from 1 in a session.
    pub ask: u32,
    pub screen: u8,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// `host → client` ([`MSG_DRAG_FILES`]): what is being dragged where the pointer left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragFiles {
    /// The [`DragAsk`] this answers.
    pub ask: u32,
    /// Names the dragged files in a [`FileAsk`], as an offer's `seq` names copied files.
    /// 0: no files are being dragged.
    pub seq: u32,
    /// How many items are dragged.
    pub count: u32,
}

/// `client → host` ([`MSG_DRAG_END`]): what the client did with the drag of `ask`. The
/// button's release follows it on the same stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragEnd {
    pub ask: u32,
    /// [`DRAG_BACK`], [`DRAG_TAKEN`] or [`DRAG_DROPPED`].
    pub end: u8,
}

/// [`DragEnd::end`]: the pointer is back on the stream, or the client began no drag of
/// its own. The host's drag goes on as if nobody had looked.
pub const DRAG_BACK: u8 = 0;
/// [`DragEnd::end`]: something on the device took the files. The host's drag ends as a
/// copy that was made.
pub const DRAG_TAKEN: u8 = 1;
/// [`DragEnd::end`]: the device's drag ended and nothing took the files. The host's drag
/// ends with nothing copied.
pub const DRAG_DROPPED: u8 = 2;

/// Set in the `seq` of dragged files ([`DragFiles::seq`]) and in no offer's.
/// cbindgen:ignore
pub const DRAG_SEQ: u32 = 1 << 31;

// Cursor channel (`design/remote-desktop-sweep.md`). Shape rides the control
// stream; per-frame position rides lossy `0xD0` ([`super::datagram::CursorState`]).
// Active only when [`CLIENT_CAP_CURSOR`](super::caps::CLIENT_CAP_CURSOR) met
// [`HOST_CAP_CURSOR`](super::caps::HOST_CAP_CURSOR) — host then stops compositing.

/// Per-side pixel cap. A 0.43 client re-frames a shape behind a `u16` length,
/// so 120² RGBA (57 600 B) is the largest it takes. Host downscales anything larger.
pub const CURSOR_SHAPE_MAX_SIDE: u16 = 120;

/// `host → client`: pointer bitmap changed. Never
/// per-frame — [`super::datagram::CursorState`] carries motion. Client caches
/// by `serial`; a known serial is a 14-byte datagram, not a resend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorShape {
    /// Bumped only on shape change; position moves keep it stable.
    pub serial: u32,
    pub w: u16,
    pub h: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    /// Straight-alpha RGBA8, exactly `w * h * 4` bytes, no padding.
    pub rgba: Vec<u8>,
}

/// `client → host` ([`MSG_CURSOR_RENDER`]): who draws the pointer, live.
/// `client_draws: true` = desktop model: host excludes the pointer and
/// forwards [`CursorShape`]/`0xD0`. `false` = capture model: host composites
/// (DWM / encoder blend, including XOR inversion) and the forwarder goes
/// quiet. Cap-negotiated sessions start `true` until told otherwise. After a [`SessionCaps`] that
/// adds [`HOST_CAP_CURSOR`](super::caps::HOST_CAP_CURSOR) it is `false` until the client sends
/// this, so the picture always holds a pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorRenderMode {
    pub client_draws: bool,
}

// Per-client access (`design/per-client-access.md`). Grant vocabulary lives
// in [`super::access`]; this is the one host → client control message.

/// `host → client`: grants or remaining lifetime
/// changed. Latest-wins, best-effort — the host enforces regardless. Lets
/// the client re-gate capture and warn before
/// [`ACCESS_EXPIRED_CLOSE_CODE`](crate::reject). Older clients miss the courtesy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessUpdate {
    /// [`super::GRANT_GAMEPAD`] family — same vocabulary as [`Welcome`](super::Welcome).
    pub grants: u32,
    /// Seconds until expiry; `0` = permanent.
    pub remaining_secs: u32,
}

/// `host → client`: what the session may do on the compositor its stream runs on now. Each field
/// is the Welcome's (`ServerHello`'s for `features`) as the host would answer this client today,
/// so a bit the client did not offer stays clear. The client takes the compositor and the bits of
/// [`LIVE_HOST_CAPS`](super::caps::LIVE_HOST_CAPS),
/// [`LIVE_HOST_CAPS2`](super::caps::LIVE_HOST_CAPS2) and
/// [`LIVE_FEATURES`](super::v2::features::LIVE_FEATURES), and ignores every other bit
/// ([`apply_live`](super::caps::apply_live)). The newest one wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionCaps {
    pub compositor: crate::config::CompositorPref,
    pub host_caps: u8,
    pub host_caps2: u8,
    pub features: super::v2::features::FeatureSet,
}

/// `host → client` ([`MSG_AUDIO_STATE`]): the operator muted this session from the
/// console. The host stops sending audio datagrams; nothing on the client's side is
/// broken, so the client says so instead of concealing a gap. Latest-wins,
/// best-effort — older clients just go quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioState {
    pub muted: bool,
}

/// `host → client` ([`MSG_PAD_SLOTS`]): the OS pad slots this session holds, one
/// bit per slot. Slot `n` is player `n + 1` to a local co-op game, so the client
/// can say which player it is instead of leaving that to whoever moved a stick
/// first. Latest-wins, best-effort; older clients just show nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadSlots {
    /// Bit `n` set = this session holds OS pad slot `n`. `0` = no pad.
    pub slots: u16,
}

/// What the host waits on before a session's first picture.
///
/// Wire values are append-only: an unknown byte reads as [`Self::Starting`], which names
/// nothing, so an older client keeps its own waiting line.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartStage {
    /// Still starting, with nothing more to say.
    #[default]
    Starting = 0,
    /// The host closes the Steam on its own screen to start this session's.
    ClosingSteam = 1,
    /// Steam is starting.
    StartingSteam = 2,
    /// Steam downloads an update before it starts.
    UpdatingSteam = 3,
    /// Steam unpacks and installs the update it downloaded.
    InstallingSteamUpdate = 4,
}

impl StartStage {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ClosingSteam,
            2 => Self::StartingSteam,
            3 => Self::UpdatingSteam,
            4 => Self::InstallingSteamUpdate,
            _ => Self::Starting,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::ClosingSteam => "closing-steam",
            Self::StartingSteam => "starting-steam",
            Self::UpdatingSteam => "updating-steam",
            Self::InstallingSteamUpdate => "installing-steam-update",
        }
    }
}

/// `host → client` ([`MSG_START_STATUS`]): what the host waits on before the first picture.
/// Latest-wins, best-effort. A client shows it until that picture; an older client shows
/// nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartStatus {
    pub stage: StartStage,
    /// How far the stage has come, 0–100. `None` when the host cannot tell.
    pub percent: Option<u8>,
}

/// `client → host` ([`MSG_PAD_IDENTITY`](super::v2::registry::MSG_PAD_IDENTITY)): who a captured
/// Steam Controller 2 is — its USB serial and its replies to Steam's feature queries — so the
/// host's virtual pad answers as the physical one. Sent before the pad's arrival.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PadIdentity {
    pub pad: u8,
    /// The USB serial string: the pad's engraved serial, or its Puck's.
    pub serial: String,
    /// `(request, reply)` pairs, id first ([`pack_identity_replies`]).
    pub replies: Vec<u8>,
    /// A Puck pad's slot, 0–3: its USB interface less 2. The host seats pads that share a Puck
    /// serial on one virtual Puck at these slots. Zero for a pad on a cable or Bluetooth.
    pub slot: u8,
}

/// `host → client` ([`MSG_PAD_FEATURE`](super::v2::registry::MSG_PAD_FEATURE)): a feature
/// report for the physical pad, id first — [`HidOutput::HidRaw`](super::HidOutput::HidRaw) with
/// [`HID_RAW_FEATURE`](super::HID_RAW_FEATURE), on the control stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PadFeature {
    pub pad: u8,
    pub data: Vec<u8>,
}

/// Longest [`PadIdentity::serial`] in bytes.
pub const PAD_IDENTITY_SERIAL_MAX: usize = 32;
/// Longest [`PadIdentity::replies`] in bytes: room for every query with margin.
pub const PAD_IDENTITY_REPLIES_MAX: usize = 4096;

/// Pack `(request, reply)` pairs as `[len][request][len][reply]…`, each part cut at 64 bytes.
pub fn pack_identity_replies<'a>(pairs: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Vec<u8> {
    let mut out = Vec::new();
    for (req, reply) in pairs {
        for part in [req, reply] {
            let part = &part[..part.len().min(64)];
            out.push(part.len() as u8);
            out.extend_from_slice(part);
        }
    }
    out
}

/// The pairs [`pack_identity_replies`] packed; `None` when a length runs past the end.
pub fn unpack_identity_replies(b: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut parts = Vec::new();
    let mut rest = b;
    while let Some((&n, tail)) = rest.split_first() {
        let n = usize::from(n);
        if n > 64 || tail.len() < n {
            return None;
        }
        parts.push(tail[..n].to_vec());
        rest = &tail[n..];
    }
    if parts.len() % 2 != 0 {
        return None;
    }
    let mut it = parts.into_iter();
    let mut pairs = Vec::new();
    while let (Some(req), Some(reply)) = (it.next(), it.next()) {
        pairs.push((req, reply));
    }
    Some(pairs)
}

/// Longest [`LaunchOutcome::message`] in UTF-8 bytes. One sentence plus a cause;
/// a host cannot make the client hold more than this.
pub const LAUNCH_MESSAGE_MAX: usize = 200;

/// Longest [`LaunchOutcome::message_id`], and each placeholder name, in bytes.
pub const LAUNCH_ID_MAX: usize = 64;

/// Most [`LaunchOutcome::message_params`]. With every field at its cap the frame stays
/// under the 1 KiB a client reads.
pub const LAUNCH_PARAMS_MAX: usize = 3;

/// How a session's library launch turned out.
///
/// Wire values are append-only: an unknown byte decodes to [`Self::Spawned`], the
/// one reading under which an older client keeps waiting instead of raising an
/// alarm it cannot justify. The host's own vocabulary maps onto this one — no
/// second set of names to drift.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaunchOutcomeKind {
    /// The host started the title for this session.
    #[default]
    Spawned = 0,
    /// Not started: an earlier session's copy is verified up, and this session
    /// took that one over.
    Adopted = 1,
    /// Adopted, but the host cannot see the process — it may be up, it may be
    /// gone. The player is owed the "start it again" move.
    AdoptedUnknown = 2,
    /// The host declined before trying: unknown id, no command, nothing to run.
    Refused = 3,
    /// Started and gone within seconds, with nothing left that looks like the game.
    Failed = 4,
    /// Handed to a Steam that has no account: the stream shows its sign-in
    /// screen, and the player plays once they are through it.
    SignInNeeded = 5,
}

impl LaunchOutcomeKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Adopted,
            2 => Self::AdoptedUnknown,
            3 => Self::Refused,
            4 => Self::Failed,
            5 => Self::SignInNeeded,
            _ => Self::Spawned,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spawned => "spawned",
            Self::Adopted => "adopted",
            Self::AdoptedUnknown => "adopted-unknown",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::SignInNeeded => "sign-in-needed",
        }
    }

    /// Did the player get the game they asked for? `false` is what a client
    /// turns into a message; the rest needs no words.
    pub fn needs_telling(self) -> bool {
        matches!(
            self,
            Self::AdoptedUnknown | Self::Refused | Self::Failed | Self::SignInNeeded
        )
    }
}

/// `host → client` ([`MSG_LAUNCH_OUTCOME`]): what became of this session's launch.
///
/// Sent once the launch resolves, and again if the game dies on the spot — so it
/// is a control message, not a `Welcome` field: the answer is not known while the
/// handshake runs. `message` is the host's own sentence, empty when it has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchOutcome {
    pub kind: LaunchOutcomeKind,
    /// Plain sentence for the player, already stripped and capped by [`Self::new`].
    pub message: String,
    /// The host message `message` is the English of (`launch_*`), empty when it has none.
    pub message_id: String,
    /// That message's placeholder values, by name.
    pub message_params: Vec<(String, String)>,
}

impl LaunchOutcome {
    /// Trims, drops control characters, and truncates to [`LAUNCH_MESSAGE_MAX`] on a
    /// char boundary. Empty in means empty out, which is "say nothing".
    pub fn new(kind: LaunchOutcomeKind, message: &str) -> Self {
        LaunchOutcome {
            kind,
            message: plain_capped(message, LAUNCH_MESSAGE_MAX),
            message_id: String::new(),
            message_params: Vec::new(),
        }
    }

    /// Names the host message `message` words, with its placeholder values, each kept plain
    /// and capped like `message`.
    pub fn worded(mut self, id: &str, params: &[(&str, &str)]) -> Self {
        self.message_id = plain_capped(id, LAUNCH_ID_MAX);
        self.message_params = capped_params(params, LAUNCH_PARAMS_MAX, LAUNCH_MESSAGE_MAX);
        self
    }

    /// Every field within its cap: what a decoder accepts.
    pub(crate) fn bounded(&self) -> bool {
        self.message.len() <= LAUNCH_MESSAGE_MAX
            && self.message_id.len() <= LAUNCH_ID_MAX
            && self.message_params.len() <= LAUNCH_PARAMS_MAX
            && params_within(&self.message_params, LAUNCH_MESSAGE_MAX)
    }

    /// The line a client shows: the host's sentence, when the player did not get the game
    /// they asked for. `None` when the launch needs no words.
    pub fn notice(&self) -> Option<&str> {
        (self.kind.needs_telling() && !self.message.is_empty()).then_some(self.message.as_str())
    }
}

/// `s` trimmed, without control characters, truncated to `max` bytes on a char boundary.
pub(crate) fn plain_capped(s: &str, max: usize) -> String {
    let mut out: String = s.trim().chars().filter(|c| !c.is_control()).collect();
    while out.len() > max {
        out.pop();
    }
    out
}

/// The first `most` of `params`, names capped at [`LAUNCH_ID_MAX`] and values at `value_max`.
pub(crate) fn capped_params(
    params: &[(&str, &str)],
    most: usize,
    value_max: usize,
) -> Vec<(String, String)> {
    params
        .iter()
        .take(most)
        .map(|(name, value)| {
            (
                plain_capped(name, LAUNCH_ID_MAX),
                plain_capped(value, value_max),
            )
        })
        .collect()
}

/// Every name within [`LAUNCH_ID_MAX`] and every value within `value_max`.
pub(crate) fn params_within(params: &[(String, String)], value_max: usize) -> bool {
    params
        .iter()
        .all(|(name, value)| name.len() <= LAUNCH_ID_MAX && value.len() <= value_max)
}

/// `client → host` ([`MSG_INPUT_EVENT`](super::v2::registry::MSG_INPUT_EVENT)): one input
/// event whose loss would stick — a key or mouse-button press or release, or a character of
/// text — on the control stream instead of the datagram plane, so QUIC resends it and keeps
/// its order. Sent only toward [`HOST_CAP2_INPUT_EDGES`](super::HOST_CAP2_INPUT_EDGES).
/// The payload is the datagram encoding unchanged, so the host feeds both paths into one
/// queue; any kind decodes, and the grants gate it exactly as they gate the datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEdge(pub crate::input::InputEvent);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::v2::msg::V2Message;

    #[test]
    fn window_loss_ppm_estimates_and_caps() {
        assert_eq!(window_loss_ppm(0, 0, 0, 0), 0);
        assert_eq!(window_loss_ppm(0, 0, 0, 1000), 0);
        // 50 of 1000 = 5%.
        assert_eq!(window_loss_ppm(50, 0, 0, 950), 50_000);
        assert!(window_loss_ppm(u64::MAX, 0, 0, 1) <= 1_000_000);
        // Late shards are reorder, not loss. 20 of 1000 = 2%.
        assert_eq!(window_loss_ppm(50, 50, 0, 1000), 0);
        assert_eq!(window_loss_ppm(50, 30, 0, 980), 20_000);
        // `late` can outrun `recovered` across a window boundary — saturate, never underflow.
        assert_eq!(window_loss_ppm(10, 25, 0, 1000), 0);
        // A partial's holes are loss beside what parity repaired: 30 + 20 of 1000 = 5%.
        assert_eq!(window_loss_ppm(30, 0, 20, 950), 50_000);
        // A dead frame's holes are too, and `late` nets the repair alone: 0 + 40 of 1000.
        assert_eq!(window_loss_ppm(10, 25, 40, 960), 40_000);
        // A window every frame of which died is all loss.
        assert_eq!(window_loss_ppm(0, 0, 500, 0), 1_000_000);
    }

    /// The message is capped and stripped where it is built, not where it is shown:
    /// a control character from a game's own output must never reach a terminal.
    #[test]
    fn launch_outcome_message_is_bounded_and_plain() {
        let long = LaunchOutcome::new(LaunchOutcomeKind::Failed, &"\u{e9}".repeat(400));
        assert!(long.message.len() <= LAUNCH_MESSAGE_MAX);
        assert_eq!(
            LaunchOutcome::from_body(&long.fields().into_body()).unwrap(),
            long
        );
        assert_eq!(
            LaunchOutcome::new(LaunchOutcomeKind::Refused, "  a\u{7}b\n  ").message,
            "ab"
        );
        let worded = LaunchOutcome::new(LaunchOutcomeKind::Failed, "Quail didn't download.")
            .worded(
                "launch_download_failed",
                &[
                    ("title", &"\u{e9}".repeat(400)),
                    ("a", "b"),
                    ("c", "d"),
                    ("e", "f"),
                ],
            );
        assert_eq!(worded.message_params.len(), LAUNCH_PARAMS_MAX);
        let frame = worded.encode_v2();
        assert!(frame.len() <= 1024, "{} bytes", frame.len());
        assert_eq!(
            LaunchOutcome::from_body(&worded.fields().into_body()).unwrap(),
            worded
        );
    }
}

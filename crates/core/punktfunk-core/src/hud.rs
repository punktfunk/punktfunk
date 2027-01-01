//! The in-stream stats overlay: one window, one snapshot, one formatter for every client.
//!
//! [`Stats`] collects a window of per-frame stamps. The connector
//! ([`crate::client::NativeClient`]) feeds receipt, host timing and its own counters; a client
//! adds decode and display stamps. [`Stats::drain`] closes the window into a
//! [`StatsSnapshot`], and [`format`] renders a snapshot as text lines, [`panel`] as sections with
//! charts, both in one of two vocabularies:
//!
//! - **Standard**: Moonlight's slice as means. Frame rates, host, decode and display time, loss
//!   and round trip. No end-to-end figure, because Moonlight has none to compare it with.
//! - **Advanced**: the capture→glass headline as p50/p95 and every stage that tiles it.
//!
//! [`Stats::history`] keeps the last minute of windows as numbers, for charts.
//!
//! Platforms draw what either returns and nothing else. `stats.md` and `stats-advanced.md` in
//! `docs-site/content/docs/(guide)/(streaming)/` explain every number.
//!
//! The words come from pf-l10n with the `l10n` feature, which every client turns on. Without
//! it this module collects and ranks but has no text: [`format`], [`panel`] and the labels are
//! absent.

#[cfg(any(test, feature = "l10n"))]
use pf_l10n::client as m;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

mod history;
pub use history::{History, Sample};
#[cfg(any(test, feature = "l10n"))]
mod panel;
#[cfg(any(test, feature = "l10n"))]
pub use panel::{
    encode_panel, panel, Chart, ChartKind, Chip, Grid, Head, Key, Panel, Row, Section, Series,
};

/// Overlay depth. Each tier shows everything the tier below it shows.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum StatsVerbosity {
    Off,
    /// One glanceable line.
    Compact,
    /// Stream facts plus the headline figures.
    Normal,
    /// Everything, down to each stage.
    Detailed,
}

impl StatsVerbosity {
    pub const ALL: [StatsVerbosity; 4] = [
        StatsVerbosity::Off,
        StatsVerbosity::Compact,
        StatsVerbosity::Normal,
        StatsVerbosity::Detailed,
    ];

    pub fn next(self) -> StatsVerbosity {
        match self {
            StatsVerbosity::Off => StatsVerbosity::Compact,
            StatsVerbosity::Compact => StatsVerbosity::Normal,
            StatsVerbosity::Normal => StatsVerbosity::Detailed,
            StatsVerbosity::Detailed => StatsVerbosity::Off,
        }
    }

    #[cfg(any(test, feature = "l10n"))]
    pub fn label(self) -> &'static str {
        match self {
            StatsVerbosity::Off => m::player_stats_verbosity_off(),
            StatsVerbosity::Compact => m::player_stats_verbosity_compact(),
            StatsVerbosity::Normal => m::player_stats_verbosity_normal(),
            StatsVerbosity::Detailed => m::player_stats_verbosity_detailed(),
        }
    }

    /// Position in [`Self::ALL`]. The C ABI, JNI and wasm exports pass tiers this way.
    pub fn index(self) -> u32 {
        self as u32
    }

    /// Inverse of [`Self::index`]. An unknown index reads as Normal.
    pub fn from_index(i: u32) -> StatsVerbosity {
        match i {
            0 => StatsVerbosity::Off,
            1 => StatsVerbosity::Compact,
            3 => StatsVerbosity::Detailed,
            _ => StatsVerbosity::Normal,
        }
    }
}

/// Corner the stats overlay sits in. Stored by Apple's `HUDPlacement` names, which devices
/// already hold; an empty or unknown name is the client's own corner.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HudCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl HudCorner {
    pub const ALL: [HudCorner; 4] = [
        HudCorner::TopLeft,
        HudCorner::TopRight,
        HudCorner::BottomLeft,
        HudCorner::BottomRight,
    ];

    pub fn from_name(s: &str) -> Option<HudCorner> {
        HudCorner::ALL.into_iter().find(|c| c.as_name() == s)
    }

    pub fn as_name(self) -> &'static str {
        match self {
            HudCorner::TopLeft => "topLeading",
            HudCorner::TopRight => "topTrailing",
            HudCorner::BottomLeft => "bottomLeading",
            HudCorner::BottomRight => "bottomTrailing",
        }
    }

    #[cfg(any(test, feature = "l10n"))]
    pub fn label(self) -> &'static str {
        match self {
            HudCorner::TopLeft => m::player_hud_placement_top_leading(),
            HudCorner::TopRight => m::player_hud_placement_top_trailing(),
            HudCorner::BottomLeft => m::player_hud_placement_bottom_leading(),
            HudCorner::BottomRight => m::player_hud_placement_bottom_trailing(),
        }
    }

    pub fn right(self) -> bool {
        matches!(self, HudCorner::TopRight | HudCorner::BottomRight)
    }

    pub fn bottom(self) -> bool {
        matches!(self, HudCorner::BottomLeft | HudCorner::BottomRight)
    }
}

/// Stats overlay sizes offered, in percent of the display scale.
pub const STATS_SCALE_PCTS: [u16; 6] = [75, 100, 125, 150, 175, 200];

/// A stored stats size as a multiplier: clamped to [`STATS_SCALE_PCTS`]' range, `0` = 100 %.
pub fn stats_scale(pct: u16) -> f32 {
    if pct == 0 {
        return 1.0;
    }
    f32::from(pct.clamp(STATS_SCALE_PCTS[0], STATS_SCALE_PCTS[5])) / 100.0
}

/// Interface sizes offered, in percent of the automatic size: the stats size's rungs.
pub const UI_SCALE_PCTS: [u16; 6] = STATS_SCALE_PCTS;

/// A stored interface size as a multiplier, read like [`stats_scale`]. `1.0` is automatic.
pub fn ui_scale(pct: u16) -> f32 {
    stats_scale(pct)
}

/// One stage over a window, µs. `n == 0` means unmeasured, never zero latency.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct Summary {
    pub n: u32,
    pub mean_us: u32,
    pub min_us: u32,
    pub max_us: u32,
    pub p50_us: u32,
    pub p95_us: u32,
    pub p99_us: u32,
}

/// Percentile `pct` of an ascending, non-empty slice: rank `len * pct / 100`, clamped to the
/// last sample. The rule every client stat uses.
pub fn rank<T: Copy>(sorted: &[T], pct: usize) -> T {
    sorted[(sorted.len() * pct / 100).min(sorted.len() - 1)]
}

impl Summary {
    /// Sorts `samples` in place and ranks them with [`rank`].
    pub fn of(samples: &mut [u32]) -> Summary {
        let n = samples.len();
        if n == 0 {
            return Summary::default();
        }
        samples.sort_unstable();
        let sum: u64 = samples.iter().map(|&s| u64::from(s)).sum();
        Summary {
            n: n.min(u32::MAX as usize) as u32,
            mean_us: (sum / n as u64) as u32,
            min_us: samples[0],
            max_us: samples[n - 1],
            p50_us: rank(samples, 50),
            p95_us: rank(samples, 95),
            p99_us: rank(samples, 99),
        }
    }

    pub fn is_measured(&self) -> bool {
        self.n > 0
    }
}

/// How the stream's dynamic range reaches the screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Hdr {
    #[default]
    Sdr,
    /// HDR stream on an HDR swapchain.
    Hdr,
    /// HDR stream tone-mapped onto SDR.
    ToneMapped,
    /// HDR stream shown on SDR with no tone-map.
    Untonemapped,
}

impl Hdr {
    #[cfg(any(test, feature = "l10n"))]
    fn tag(self) -> Option<&'static str> {
        match self {
            Hdr::Sdr => None,
            Hdr::Hdr => Some("HDR"),
            Hdr::ToneMapped => Some("HDR→SDR"),
            Hdr::Untonemapped => Some(m::overlay_hdr_raw()),
        }
    }
}

/// Why Automatic bitrate last cut the rate. Cleared once the rate climbs again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum RateCut {
    /// Lost packets, dropped frames or a flushed queue.
    Loss = 1,
    /// The decoder kept asking for keyframes.
    Repairs = 2,
    /// Frames took longer to decode.
    Decoder = 3,
    /// The host took longer to encode.
    Encoder = 4,
    /// Packets arrived later: a queue is building on the path.
    Delay = 5,
}

impl RateCut {
    /// `0` is no cut, the cell's resting value.
    pub fn from_code(code: u8) -> Option<RateCut> {
        Some(match code {
            1 => RateCut::Loss,
            2 => RateCut::Repairs,
            3 => RateCut::Decoder,
            4 => RateCut::Encoder,
            5 => RateCut::Delay,
            _ => return None,
        })
    }

    /// What a window's [`Reason`](crate::abr::Reason) tells a player. Several
    /// signals share a word: lost frames, a flush and shard loss are all
    /// "packet loss" to the person watching. `None` = no cut in it.
    pub fn of_reason(reason: crate::abr::Reason) -> Option<RateCut> {
        use crate::abr::Reason;
        Some(match reason {
            Reason::LostFrame | Reason::Flush | Reason::Loss => RateCut::Loss,
            Reason::KeyframeAsks => RateCut::Repairs,
            Reason::Decode => RateCut::Decoder,
            Reason::Encode => RateCut::Encoder,
            Reason::Owd => RateCut::Delay,
            Reason::Clean | Reason::Quiet | Reason::Blip => return None,
        })
    }

    /// The overlay's field for the cut: `bitrate lowered: packet loss`.
    #[cfg(any(test, feature = "l10n"))]
    pub fn label(self) -> &'static str {
        match self {
            RateCut::Loss => m::overlay_rate_cut_loss(),
            RateCut::Repairs => m::overlay_rate_cut_repairs(),
            RateCut::Decoder => m::overlay_rate_cut_decoder(),
            RateCut::Encoder => m::overlay_rate_cut_encoder(),
            RateCut::Delay => m::overlay_rate_cut_delay(),
        }
    }
}

/// Where the Advanced headline interval stops. Set by what the window measured.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Endpoint {
    Received,
    Decoded,
    Displayed,
    OnGlass,
}

impl Endpoint {
    /// The headline's span field: `capture→displayed`.
    #[cfg(any(test, feature = "l10n"))]
    pub fn label(self) -> &'static str {
        match self {
            Endpoint::Received => m::overlay_capture_to_received(),
            Endpoint::Decoded => m::overlay_capture_to_decoded(),
            Endpoint::Displayed => m::overlay_capture_to_displayed(),
            Endpoint::OnGlass => m::overlay_capture_to_on_glass(),
        }
    }
}

/// How a platform paints a line. The wire code is the discriminant.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Role {
    /// Stream facts and headline figures.
    #[default]
    Primary = 0,
    /// Breakdowns under a headline.
    Detail = 1,
    /// Context that is not a cost: an excluded floor, a readback.
    Muted = 2,
    /// Something is wrong: loss, a clock that lies, a capped panel.
    Warn = 3,
}

impl Role {
    pub fn from_code(c: u8) -> Role {
        match c {
            1 => Role::Detail,
            2 => Role::Muted,
            3 => Role::Warn,
            _ => Role::Primary,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HudLine {
    pub role: Role,
    pub text: String,
    /// The fields `text` joins with ` · `, in order, for a client that draws each on its own.
    /// A line that is not a row of fields holds itself as the only one.
    pub fields: Vec<String>,
}

impl HudLine {
    /// A line of one field.
    pub fn new(role: Role, text: String) -> HudLine {
        HudLine {
            role,
            fields: vec![text.clone()],
            text,
        }
    }
}

/// A line only one platform can measure. `tier` is the lowest tier that shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Extra {
    pub text: String,
    pub tier: StatsVerbosity,
    /// Shown only with Advanced statistics on.
    pub advanced_only: bool,
    pub role: Role,
}

impl Extra {
    /// An Advanced, Detailed-tier line: the common case for a platform diagnostic.
    pub fn detail(text: impl Into<String>) -> Extra {
        Extra {
            text: text.into(),
            tier: StatsVerbosity::Detailed,
            advanced_only: true,
            role: Role::Muted,
        }
    }
}

/// The charge of the device this client runs on. A device without a battery has none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Battery {
    /// 0–100.
    pub percent: u8,
    /// On external power, also while the level no longer rises.
    pub charging: bool,
}

impl Battery {
    /// 20 %, where a controller's battery reads low too.
    pub const LOW_PCT: u8 = 20;

    pub fn is_low(self) -> bool {
        self.percent <= Self::LOW_PCT
    }
}

/// How busy the host is, 0–100 each. `None` = the host does not measure it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct HostLoad {
    /// The graphics card the stream is encoded on.
    pub gpu_pct: Option<u8>,
    /// The whole computer.
    pub cpu_pct: Option<u8>,
}

/// Session-cumulative counters and live gauges, read when a window closes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub frames_dropped: u64,
    pub fec_recovered: u64,
    pub mic_sent: u64,
    pub mic_dropped: u64,
    pub audio_buffer_ms: u32,
    pub av_offset_ms: i32,
    /// Smoothed QUIC round trip, µs. `0` = unknown.
    pub rtt_us: u32,
    pub target_kbps: u32,
    /// [`RateCut`] code; `0` = the rate has not been cut since it last climbed.
    pub rate_cut: u8,
    /// The host's newest line on the rate; `None` while this client runs the controller.
    pub rate_line: Option<crate::quic::RateLine>,
    /// RFIs this client sent in the last 60 s. A gauge, not windowed.
    pub rfis_last_min: u32,
    /// OS pad slots this session holds, one bit each ([`crate::quic::PadSlots`]).
    pub pad_slots: u16,
    /// The mode's refresh rate, millihertz. `0` = unknown.
    pub refresh_mhz: u32,
}

/// One closed window. Latencies are raw; [`format`] applies the OS-floor policy.
#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct StatsSnapshot {
    pub window_ms: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    /// The exact rate in millihertz when it is not whole hertz, else `0` ([`Mode::refresh_mhz`]).
    ///
    /// [`Mode::refresh_mhz`]: crate::config::Mode::refresh_mhz
    pub refresh_mhz: u32,
    /// The decoded picture's size, set by an embedder that knows it. A host that scales sends
    /// less than `width`×`height`, and the mode line then leads with this.
    pub picture: Option<(u32, u32)>,
    /// `H.264`, `HEVC`, `AV1` or `PyroWave`; empty when unknown.
    pub codec: String,
    pub bit_depth: u8,
    pub hdr: Hdr,
    pub chroma_444: bool,
    /// The session asked for 4:4:4. With `chroma_444` false the host declined.
    pub asked_444: bool,
    /// Decode path or decoder name. Empty until the first frame decodes.
    pub decoder: String,
    pub preset: Option<String>,
    /// The monitor this session mirrors, by connector. `None` on a screen of its own.
    pub screen: Option<String>,
    /// The role this session got among the host's screens; `None` without one.
    pub role: Option<crate::quic::v2::hello::Role>,
    /// Why the role is not the one asked; `None` from a host that does not say.
    pub role_reason: Option<crate::quic::v2::hello::RoleReason>,
    /// AUs received, and their payload bytes (goodput: no FEC, no headers).
    pub received: u32,
    pub bytes: u64,
    /// `None` on a platform that cannot see decodes or presents.
    pub decoded: Option<u32>,
    pub presented: Option<u32>,
    pub target_kbps: u32,
    /// The bitrate controller moves `target_kbps`.
    pub auto_rate: bool,
    /// Why the controller last lowered `target_kbps`, until it climbs again.
    pub rate_cut: Option<RateCut>,
    /// What sets the rate, in the host's word, when the host decides it.
    pub rate_line: Option<crate::quic::RateLine>,
    /// Loss repairs (RFIs) this client asked for in the last 60 s.
    pub rfis_last_min: u32,
    /// Capture → displayed, and capture → decoded (the headline when nothing reached glass).
    pub e2e: Summary,
    pub e2e_decoded: Summary,
    /// Capture → received, then its 0xCF split into the host's share and the rest.
    pub host_net: Summary,
    pub host: Summary,
    pub net: Summary,
    pub decode: Summary,
    pub display: Summary,
    /// `display` split: decoded → present submit, submit → displayed.
    pub pace: Summary,
    pub latch: Summary,
    /// The OS present pipeline depth no client can pace under.
    pub os_floor: Summary,
    pub host_queue: Summary,
    pub host_encode: Summary,
    pub host_xfer: Summary,
    pub host_pace: Summary,
    /// Moonlight's own figures, apart from the spans above. The Standard view reads these.
    pub moonlight: MoonlightStats,
    /// The displayed stamp is a true on-glass instant.
    pub on_glass: bool,
    /// `decode` sits inside `display` (the async Vulkan rung) and must not tile with it.
    pub decode_overlaps_display: bool,
    /// Subtract `os_floor` from `e2e` and `display` before showing them.
    pub shave_os_floor: bool,
    /// No clock offset was measured; cross-machine figures assume one clock.
    pub same_host_clock: bool,
    /// Capture-anchored samples that came out ≤ 0: the clock offset is wrong.
    pub skew_trimmed: u32,
    pub lost: u32,
    /// `None` on a platform that does not count its own pacing drops.
    pub skipped: Option<u32>,
    pub skipped_overflow: u32,
    pub fec: u32,
    pub mic_sent: u32,
    pub mic_dropped: u32,
    /// The microphone sent something this session, so its figures stay while it is silent.
    pub mic_used: bool,
    pub rtt_us: Option<u32>,
    pub audio_buffer_ms: u32,
    /// Positive = audio behind the picture.
    pub av_offset_ms: i32,
    /// An offset was measured this session, so `av_offset_ms` 0 is a figure and not a gap.
    pub av_measured: bool,
    pub audio_lossless: bool,
    pub audio_rate_hz: u32,
    pub audio_bits: u8,
    pub audio_channels: u8,
    /// OS pad slots this session holds, one bit each. Bit `n` = player `n + 1`;
    /// `0` = no pad, which is most sessions.
    pub pad_slots: u16,
    pub battery: Option<Battery>,
    pub host_load: HostLoad,
    pub extras: Vec<Extra>,
}

/// Moonlight's latency figures, each measured per frame where Moonlight and Sunshine stamp it.
/// A series the platform cannot stamp stays unmeasured.
#[derive(Clone, PartialEq, Debug, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct MoonlightStats {
    /// Sunshine's host processing latency: capture → the send thread takes the encoded frame
    /// up, before sealing, error correction and the paced send. A repeated picture has none.
    pub host: Summary,
    /// Decoding time: received, after error correction → the decoder call returned.
    pub decode: Summary,
    /// Frame queue delay: the decoder returned → rendering started.
    pub queue: Summary,
    /// Rendering time: rendering started → the present call returned, a vsync wait included.
    pub render: Summary,
}

impl StatsSnapshot {
    fn secs(&self) -> f64 {
        f64::from(self.window_ms.max(1)) / 1000.0
    }

    pub fn received_fps(&self) -> f64 {
        f64::from(self.received) / self.secs()
    }

    pub fn decoded_fps(&self) -> Option<f64> {
        self.decoded.map(|n| f64::from(n) / self.secs())
    }

    pub fn presented_fps(&self) -> Option<f64> {
        self.presented.map(|n| f64::from(n) / self.secs())
    }

    pub fn mbps(&self) -> f64 {
        self.bytes as f64 * 8.0 / 1e6 / self.secs()
    }

    /// The headline latency, the median. `None` while no stage up to a picture is measured.
    pub fn latency_us(&self) -> Option<u32> {
        headline(self).map(|(p50, _, _)| p50)
    }

    /// `lost / (received + lost)`, percent.
    pub fn lost_pct(&self) -> f64 {
        pct(self.lost, self.received.saturating_add(self.lost))
    }

    /// [`lost_pct`](Self::lost_pct), or `None` when the window held under
    /// [`THIN_WINDOW_FRAMES`] frames and a share would mislead.
    #[cfg(any(test, feature = "l10n"))]
    fn lost_share(&self) -> Option<f64> {
        (self.received.saturating_add(self.lost) >= THIN_WINDOW_FRAMES).then(|| self.lost_pct())
    }

    /// `lost x.x%`, or `lost N` in a thin window.
    #[cfg(any(test, feature = "l10n"))]
    fn lost_label(&self) -> String {
        match self.lost_share() {
            Some(p) => m::overlay_lost(format!("{p:.1}%")),
            None => m::overlay_lost(self.lost),
        }
    }

    /// Where the Advanced headline stops: the furthest point this window measured.
    pub fn endpoint(&self) -> Option<Endpoint> {
        if self.e2e.is_measured() {
            Some(if self.on_glass {
                Endpoint::OnGlass
            } else {
                Endpoint::Displayed
            })
        } else if self.e2e_decoded.is_measured() {
            Some(Endpoint::Decoded)
        } else if self.host_net.is_measured() {
            Some(Endpoint::Received)
        } else {
            None
        }
    }

    /// The mode's refresh rate, millihertz.
    #[cfg(any(test, feature = "l10n"))]
    fn millihz(&self) -> u32 {
        crate::config::Mode {
            width: self.width,
            height: self.height,
            refresh_hz: self.refresh_hz,
            refresh_mhz: self.refresh_mhz,
        }
        .millihz()
    }

    /// `skipped` over the frames there were to show, percent.
    #[cfg(any(test, feature = "l10n"))]
    fn skipped_pct(&self) -> Option<f64> {
        let shown = self.decoded.unwrap_or(self.received);
        self.skipped.map(|k| pct(k, shown.max(k)))
    }

    fn floor_us(&self, pick: fn(&Summary) -> u32) -> u32 {
        if self.shave_os_floor && self.os_floor.is_measured() {
            pick(&self.os_floor)
        } else {
            0
        }
    }
}

/// The connection dot, rated from what the wire did in a window. Ordered best to worst after
/// `Starting`, so the worst of several windows is their `max`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub enum Quality {
    /// No window has closed yet.
    #[default]
    Starting,
    Good,
    /// Loss that FEC repaired, or a long round trip.
    Fair,
    /// A frame given up on, a recovery ask, or a very long round trip.
    Poor,
}

impl Quality {
    /// Stable, `0` starting to `3` poor: the number a C ABI, JNI or wasm export passes.
    pub fn index(self) -> u32 {
        self as u32
    }
}

/// Round trip above which the dot reads Poor: every input lags visibly. Initial value.
const POOR_RTT_US: u32 = 150_000;
/// Round trip above which the dot reads Fair: past a LAN or a nearby WAN. Initial value.
const FAIR_RTT_US: u32 = 60_000;

/// What [`quality`] carries from one window to the next.
#[derive(Clone, Debug, Default)]
pub struct QualityState {
    /// The last three windows' ratings, newest first; `Starting` fills a slot not yet rated.
    recent: [Quality; 3],
    /// `rfis_last_min` at the previous window, to see the gauge rise.
    rfis_last_min: u32,
}

impl QualityState {
    /// The dot: the worst of the last three windows, so one bad second shows for three.
    pub fn shown(&self) -> Quality {
        self.recent.iter().copied().max().unwrap_or_default()
    }
}

/// Rate the window `snap` closed, and return what the dot shows now ([`QualityState::shown`]).
///
/// Poor: a frame given up on, a recovery ask, or a round trip over [`POOR_RTT_US`]. Fair: FEC
/// repaired shards, or a round trip over [`FAIR_RTT_US`]. Good otherwise. Presentation skips
/// are the client's own pacing and never count.
pub fn quality(snap: &StatsSnapshot, state: &mut QualityState) -> Quality {
    // The 60 s gauge hides an ask made while an older one ages out.
    let asked = snap.rfis_last_min > state.rfis_last_min;
    state.rfis_last_min = snap.rfis_last_min;
    let rtt = snap.rtt_us.unwrap_or(0);
    let now = if snap.lost > 0 || asked || rtt > POOR_RTT_US {
        Quality::Poor
    } else if snap.fec > 0 || rtt > FAIR_RTT_US {
        Quality::Fair
    } else {
        Quality::Good
    };
    state.recent.rotate_right(1);
    state.recent[0] = now;
    state.shown()
}

/// Below this many frames in a window, loss shows as a count. A still screen on a
/// Windows host sends almost none, so one lost frame would read as tens of percent.
#[cfg(any(test, feature = "l10n"))]
const THIN_WINDOW_FRAMES: u32 = 30;

fn pct(part: u32, whole: u32) -> f64 {
    if whole == 0 {
        0.0
    } else {
        f64::from(part) * 100.0 / f64::from(whole)
    }
}

/// How the overlay names a pad-slot mask; `None` when this session holds no pad, or
/// slot 0 alone. One place, so no client invents its own numbering for which player it is.
///
/// Slot `n` is player `n + 1`: a local co-op game reads the OS slot order, and slot 0
/// is its P1. A lone player 1 is every solo session, so naming it only confuses.
#[cfg(any(test, feature = "l10n"))]
pub fn player_label(slots: u16) -> Option<String> {
    if slots == 1 {
        return None;
    }
    let players: Vec<String> = (0..crate::input::MAX_PADS)
        .filter(|n| slots & (1 << n) != 0)
        .map(|n| (n + 1).to_string())
        .collect();
    match players.len() {
        0 => None,
        n => Some(m::overlay_players(n as u64, players.join(" · "))),
    }
}

/// `Screen HDMI-A-1` on a session that mirrors a monitor, the role's name on a main or second
/// screen of its own; nothing on the only screen.
#[cfg(any(test, feature = "l10n"))]
fn screen_field(s: &StatsSnapshot) -> Option<String> {
    use crate::quic::v2::hello::Role as ScreenRole;
    let role = match s.role {
        Some(ScreenRole::Main) => Some(m::screen_role_main()),
        Some(ScreenRole::Second) => Some(m::screen_role_second()),
        Some(ScreenRole::Only) | None => None,
    };
    match &s.screen {
        Some(c) => Some(format!("{} {c}", m::overlay_screen())),
        None => role.map(String::from),
    }
}

/// Samples beyond this are stale stamps, not latency.
const SANE_NS: i128 = 10_000_000_000;
/// Frames waiting for their 0xCF host timing. 256 ≈ 2 s at 120 Hz.
const PENDING_CAP: usize = 256;

#[derive(Default)]
struct Cursors {
    dropped: u64,
    fec: u64,
    mic_sent: u64,
    mic_dropped: u64,
}

impl Cursors {
    fn seed(c: &Counters) -> Cursors {
        Cursors {
            dropped: c.frames_dropped,
            fec: c.fec_recovered,
            mic_sent: c.mic_sent,
            mic_dropped: c.mic_dropped,
        }
    }
}

fn delta(total: u64, cursor: &mut u64) -> u32 {
    let d = total.saturating_sub(*cursor);
    *cursor = total;
    d.min(u64::from(u32::MAX)) as u32
}

struct Window {
    start: Instant,
    received: u32,
    bytes: u64,
    decoded: u32,
    presented: u32,
    e2e: Vec<u32>,
    e2e_decoded: Vec<u32>,
    host_net: Vec<u32>,
    host: Vec<u32>,
    net: Vec<u32>,
    decode: Vec<u32>,
    display: Vec<u32>,
    pace: Vec<u32>,
    latch: Vec<u32>,
    os_floor: Vec<u32>,
    host_queue: Vec<u32>,
    host_encode: Vec<u32>,
    host_xfer: Vec<u32>,
    host_pace: Vec<u32>,
    moonlight: MoonlightWindow,
    overlaps: bool,
    trimmed: u32,
    skipped: u32,
    skipped_overflow: u32,
    // Sticky for the session: a platform that counts once counts from then on.
    counts_decoded: bool,
    counts_presented: bool,
    counts_skipped: bool,
    measures_av: bool,
    // Gauges their owner sets. They hold until the next set, across windows.
    battery: Option<Battery>,
    host_load: HostLoad,
    history: History,
    // `(pts, host_net)`. Survive a window boundary: a timing lands a frame or two after its AU.
    pending: VecDeque<(u64, u32)>,
    cursors: Cursors,
}

impl Window {
    fn new(now: Instant) -> Window {
        Window {
            start: now,
            received: 0,
            bytes: 0,
            decoded: 0,
            presented: 0,
            e2e: Vec::new(),
            e2e_decoded: Vec::new(),
            host_net: Vec::new(),
            host: Vec::new(),
            net: Vec::new(),
            decode: Vec::new(),
            display: Vec::new(),
            pace: Vec::new(),
            latch: Vec::new(),
            os_floor: Vec::new(),
            host_queue: Vec::new(),
            host_encode: Vec::new(),
            host_xfer: Vec::new(),
            host_pace: Vec::new(),
            moonlight: MoonlightWindow::default(),
            overlaps: false,
            trimmed: 0,
            skipped: 0,
            skipped_overflow: 0,
            counts_decoded: false,
            counts_presented: false,
            counts_skipped: false,
            measures_av: false,
            battery: None,
            host_load: HostLoad::default(),
            history: History::default(),
            pending: VecDeque::with_capacity(PENDING_CAP),
            cursors: Cursors::default(),
        }
    }

    fn restart(&mut self, now: Instant) {
        self.start = now;
        self.received = 0;
        self.bytes = 0;
        self.decoded = 0;
        self.presented = 0;
        for v in [
            &mut self.e2e,
            &mut self.e2e_decoded,
            &mut self.host_net,
            &mut self.host,
            &mut self.net,
            &mut self.decode,
            &mut self.display,
            &mut self.pace,
            &mut self.latch,
            &mut self.os_floor,
            &mut self.host_queue,
            &mut self.host_encode,
            &mut self.host_xfer,
            &mut self.host_pace,
            &mut self.moonlight.host,
            &mut self.moonlight.decode,
            &mut self.moonlight.queue,
            &mut self.moonlight.render,
        ] {
            v.clear();
        }
        self.overlaps = false;
        self.trimmed = 0;
        self.skipped = 0;
        self.skipped_overflow = 0;
    }
}

/// Per-frame samples of [`MoonlightStats`].
#[derive(Default)]
struct MoonlightWindow {
    host: Vec<u32>,
    decode: Vec<u32>,
    queue: Vec<u32>,
    render: Vec<u32>,
}

/// `stamp + offset − pts`, µs, when it is a latency at all. `Err(true)` = impossible (≤ 0).
fn capture_anchored(stamp_ns: u64, offset_ns: i64, pts_ns: u64) -> Result<u32, bool> {
    let v = i128::from(stamp_ns) + i128::from(offset_ns) - i128::from(pts_ns);
    if v <= 0 {
        Err(true)
    } else if v >= SANE_NS {
        Err(false)
    } else {
        Ok((v / 1000) as u32)
    }
}

/// `later − earlier` on one clock, µs. A backwards step reads 0.
fn local(later_ns: u64, earlier_ns: u64) -> Option<u32> {
    let d = later_ns.saturating_sub(earlier_ns);
    (i128::from(d) < SANE_NS).then_some((d / 1000) as u32)
}

/// A window shared by every thread that sees a stamp. Cheap to note into: one relaxed load
/// while disabled, one uncontended lock while enabled.
pub struct Stats {
    enabled: AtomicBool,
    /// Host − client, ns. `0` = never measured.
    clock_offset: Arc<AtomicI64>,
    window: Mutex<Window>,
}

impl Stats {
    pub fn new(clock_offset: Arc<AtomicI64>) -> Stats {
        Stats {
            enabled: AtomicBool::new(true),
            clock_offset,
            window: Mutex::new(Window::new(Instant::now())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Window> {
        self.window.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn enabled(&self) -> bool {
        self.live()
    }

    /// Turning sampling on opens a fresh window, re-seeds the counter cursors from `c` and
    /// empties the history, so both cover only time the overlay was up.
    pub fn set_enabled(&self, on: bool, c: &Counters) {
        let was = self.enabled.swap(on, Ordering::Relaxed);
        if on && !was {
            let mut w = self.lock();
            w.restart(Instant::now());
            w.cursors = Cursors::seed(c);
            w.history = History::default();
        }
    }

    /// One received AU, or one piece of one. Only the piece that `completes_au` counts a frame
    /// and stamps receipt.
    pub fn note_received(&self, pts_ns: u64, received_ns: u64, bytes: usize, completes_au: bool) {
        if !self.live() {
            return;
        }
        let offset = self.clock_offset.load(Ordering::Relaxed);
        let mut w = self.lock();
        w.bytes += bytes as u64;
        if !completes_au {
            return;
        }
        w.received = w.received.saturating_add(1);
        if received_ns == 0 {
            return;
        }
        match capture_anchored(received_ns, offset, pts_ns) {
            Ok(us) => {
                w.host_net.push(us);
                if w.pending.len() >= PENDING_CAP {
                    w.pending.pop_front();
                }
                w.pending.push_back((pts_ns, us));
            }
            Err(true) => w.trimmed = w.trimmed.saturating_add(1),
            Err(false) => {}
        }
    }

    /// The host's own share of one AU (0xCF), matched to its receipt by `pts_ns`. Its
    /// Sunshine span feeds Moonlight's host figure whatever the match; a repeat's `0` does not.
    pub fn note_host_timing(&self, t: &crate::quic::HostTiming) {
        if !self.live() {
            return;
        }
        let mut w = self.lock();
        if let Some(r) = t.ready_us.filter(|&r| r > 0) {
            w.moonlight.host.push(r);
        }
        let Some(i) = w.pending.iter().rposition(|(p, _)| *p == t.pts_ns) else {
            return;
        };
        let Some((_, host_net)) = w.pending.remove(i) else {
            return;
        };
        w.host.push(t.host_us);
        w.net.push(host_net.saturating_sub(t.host_us));
        if let Some(s) = t.stages {
            w.host_queue.push(s.queue_us);
            w.host_encode.push(s.encode_us);
            w.host_pace.push(s.pace_us);
            // The residual (seal, FEC, channel wait) is what makes the four stages tile host_us.
            let named = s
                .queue_us
                .saturating_add(s.encode_us)
                .saturating_add(s.pace_us);
            w.host_xfer.push(t.host_us.saturating_sub(named));
        }
    }

    /// One frame out of the decoder. Counts it and stamps capture → decoded.
    pub fn note_decoded(&self, pts_ns: u64, decoded_ns: u64) {
        if !self.live() {
            return;
        }
        let offset = self.clock_offset.load(Ordering::Relaxed);
        let mut w = self.lock();
        w.counts_decoded = true;
        w.decoded = w.decoded.saturating_add(1);
        if let Ok(us) = capture_anchored(decoded_ns, offset, pts_ns) {
            w.e2e_decoded.push(us);
        }
    }

    /// One received → decoded duration. `overlaps_display`: the rung returns at submission,
    /// so this was fence-waited and the time also sits inside `display`.
    pub fn note_decode_us(&self, us: u64, overlaps_display: bool) {
        if !self.live() {
            return;
        }
        let mut w = self.lock();
        w.overlaps |= overlaps_display;
        w.decode.push(us.min(u64::from(u32::MAX)) as u32);
    }

    /// Moonlight's decoding time for one frame: received → the decoder call returned, while a
    /// hardware decode may still run.
    pub fn note_moonlight_decode_us(&self, us: u64) {
        if !self.live() {
            return;
        }
        self.lock()
            .moonlight
            .decode
            .push(us.min(u64::from(u32::MAX)) as u32);
    }

    /// Moonlight's frame queue delay and rendering time for one shown frame, on one clock: the
    /// decoder returned, rendering started, the present call returned.
    pub fn note_moonlight_render(&self, returned_ns: u64, started_ns: u64, presented_ns: u64) {
        if !self.live() || returned_ns == 0 {
            return;
        }
        let mut w = self.lock();
        if let Some((q, r)) = local(started_ns, returned_ns).zip(local(presented_ns, started_ns)) {
            w.moonlight.queue.push(q);
            w.moonlight.render.push(r);
        }
    }

    /// Moonlight's frame queue delay alone, for a platform whose present call has no rendering
    /// span to time: the decoder returned → the present call.
    pub fn note_moonlight_queue(&self, returned_ns: u64, presented_ns: u64) {
        if !self.live() || returned_ns == 0 {
            return;
        }
        if let Some(q) = local(presented_ns, returned_ns) {
            self.lock().moonlight.queue.push(q);
        }
    }

    /// One frame reached the screen. `submitted_ns` is `0` when the platform cannot tell a
    /// present submit from the displayed instant.
    pub fn note_displayed(
        &self,
        pts_ns: u64,
        decoded_ns: u64,
        submitted_ns: u64,
        displayed_ns: u64,
    ) {
        self.note_displayed_split(pts_ns, decoded_ns, submitted_ns, 0, displayed_ns);
    }

    /// [`Self::note_displayed`] with the instant our own GPU work for the present was
    /// done. Then `latch` is submit → GPU done, ours, and `os_floor` is GPU done → glass:
    /// the compositor's margin and the vblank, which no pacing on our side gets under.
    /// `gpu_done_ns` 0 keeps `latch` as submit → glass.
    pub fn note_displayed_split(
        &self,
        pts_ns: u64,
        decoded_ns: u64,
        submitted_ns: u64,
        gpu_done_ns: u64,
        displayed_ns: u64,
    ) {
        if !self.live() {
            return;
        }
        let offset = self.clock_offset.load(Ordering::Relaxed);
        let mut w = self.lock();
        w.counts_presented = true;
        w.presented = w.presented.saturating_add(1);
        if let Ok(us) = capture_anchored(displayed_ns, offset, pts_ns) {
            w.e2e.push(us);
        }
        if decoded_ns == 0 {
            return;
        }
        if let Some(us) = local(displayed_ns, decoded_ns) {
            w.display.push(us);
        }
        if submitted_ns == 0 {
            return;
        }
        let Some(p) = local(submitted_ns, decoded_ns) else {
            return;
        };
        // A GPU-done stamp before the submit is a clock artefact: fall back to the whole.
        let split = (gpu_done_ns >= submitted_ns && gpu_done_ns <= displayed_ns)
            .then(|| local(gpu_done_ns, submitted_ns).zip(local(displayed_ns, gpu_done_ns)))
            .flatten();
        match split {
            Some((ours, floor)) => {
                w.pace.push(p);
                w.latch.push(ours);
                w.os_floor.push(floor);
            }
            None => {
                if let Some(l) = local(displayed_ns, submitted_ns) {
                    w.pace.push(p);
                    w.latch.push(l);
                }
            }
        }
    }

    /// One sample of the OS present pipeline depth.
    pub fn note_os_floor_us(&self, us: u64) {
        if !self.live() {
            return;
        }
        self.lock()
            .os_floor
            .push(us.min(u64::from(u32::MAX)) as u32);
    }

    /// Frames the client chose not to show: newer ones won (`pacing`), or the decoder fell
    /// behind and whole AUs were dropped before feeding (`overflow`).
    pub fn note_skipped(&self, pacing: u32, overflow: u32) {
        if !self.live() {
            return;
        }
        let mut w = self.lock();
        w.counts_skipped = true;
        w.skipped = w.skipped.saturating_add(pacing).saturating_add(overflow);
        w.skipped_overflow = w.skipped_overflow.saturating_add(overflow);
    }

    /// This device's battery, from whoever reads it. `None` = it has none.
    pub fn set_battery(&self, battery: Option<Battery>) {
        self.lock().battery = battery;
    }

    /// The host's newest report of its load. The default clears it.
    pub fn set_host_load(&self, load: HostLoad) {
        self.lock().host_load = load;
    }

    /// The newest drained windows as numbers, the last snapshot's among them.
    pub fn history(&self) -> History {
        self.lock().history.clone()
    }

    pub fn drain(&self, c: &Counters) -> StatsSnapshot {
        self.drain_at(c, Instant::now())
    }

    /// Close the window at `now` and keep its [`Sample`]. Facts the window cannot see (mode,
    /// codec, decoder) stay at their defaults for the caller to fill.
    pub fn drain_at(&self, c: &Counters, now: Instant) -> StatsSnapshot {
        let offset = self.clock_offset.load(Ordering::Relaxed);
        let mut guard = self.lock();
        let w = &mut *guard;
        let elapsed = now
            .saturating_duration_since(w.start)
            .max(Duration::from_millis(1));
        w.measures_av |= c.av_offset_ms != 0;
        let snap = StatsSnapshot {
            window_ms: elapsed.as_millis().min(u128::from(u32::MAX)) as u32,
            received: w.received,
            bytes: w.bytes,
            decoded: w.counts_decoded.then_some(w.decoded),
            presented: w.counts_presented.then_some(w.presented),
            target_kbps: c.target_kbps,
            rate_cut: RateCut::from_code(c.rate_cut),
            rate_line: c.rate_line,
            rfis_last_min: c.rfis_last_min,
            e2e: Summary::of(&mut w.e2e),
            e2e_decoded: Summary::of(&mut w.e2e_decoded),
            host_net: Summary::of(&mut w.host_net),
            host: Summary::of(&mut w.host),
            net: Summary::of(&mut w.net),
            decode: Summary::of(&mut w.decode),
            display: Summary::of(&mut w.display),
            pace: Summary::of(&mut w.pace),
            latch: Summary::of(&mut w.latch),
            os_floor: Summary::of(&mut w.os_floor),
            host_queue: Summary::of(&mut w.host_queue),
            host_encode: Summary::of(&mut w.host_encode),
            host_xfer: Summary::of(&mut w.host_xfer),
            host_pace: Summary::of(&mut w.host_pace),
            moonlight: MoonlightStats {
                host: Summary::of(&mut w.moonlight.host),
                decode: Summary::of(&mut w.moonlight.decode),
                queue: Summary::of(&mut w.moonlight.queue),
                render: Summary::of(&mut w.moonlight.render),
            },
            decode_overlaps_display: w.overlaps,
            same_host_clock: offset == 0,
            skew_trimmed: w.trimmed,
            lost: delta(c.frames_dropped, &mut w.cursors.dropped),
            skipped: w.counts_skipped.then_some(w.skipped),
            skipped_overflow: w.skipped_overflow,
            fec: delta(c.fec_recovered, &mut w.cursors.fec),
            mic_sent: delta(c.mic_sent, &mut w.cursors.mic_sent),
            mic_dropped: delta(c.mic_dropped, &mut w.cursors.mic_dropped),
            mic_used: c.mic_sent > 0 || c.mic_dropped > 0,
            rtt_us: (c.rtt_us > 0).then_some(c.rtt_us),
            audio_buffer_ms: c.audio_buffer_ms,
            av_offset_ms: c.av_offset_ms,
            av_measured: w.measures_av,
            pad_slots: c.pad_slots,
            battery: w.battery,
            host_load: w.host_load,
            ..StatsSnapshot::default()
        };
        w.history.push(Sample::of(&snap, c.refresh_mhz));
        w.restart(now);
        snap
    }
}

/// The overlay for `s` at `tier`, in the Advanced vocabulary when `advanced`.
///
/// The player line leads, in both vocabularies and at every tier: which controller
/// this session is is a session fact, not a diagnostic, and a co-op guest reads it
/// before anything else. Silent with no pad or a lone player 1 ([`player_label`]).
#[cfg(any(test, feature = "l10n"))]
pub fn format(s: &StatsSnapshot, tier: StatsVerbosity, advanced: bool) -> Vec<HudLine> {
    if tier == StatsVerbosity::Off {
        return Vec::new();
    }
    let mut lines = if tier == StatsVerbosity::Compact {
        let mut fields = compact_fields(s, advanced);
        fields.extend(battery_field(s, tier));
        vec![line(Role::Primary, fields)]
    } else if advanced {
        advanced_lines(s, tier)
    } else {
        standard_lines(s, tier)
    };
    if let Some(player) = player_label(s.pad_slots) {
        lines.insert(0, text(Role::Primary, player));
    }
    lines.extend(extras(s, tier, advanced));
    lines
}

/// The battery where `tier` shows it: only while the device runs on it, and at Compact only
/// once it is low.
#[cfg(any(test, feature = "l10n"))]
fn battery(s: &StatsSnapshot, tier: StatsVerbosity) -> Option<Battery> {
    s.battery
        .filter(|b| !b.charging && (tier > StatsVerbosity::Compact || b.is_low()))
}

/// [`battery`] as the last field of the first line.
#[cfg(any(test, feature = "l10n"))]
fn battery_field(s: &StatsSnapshot, tier: StatsVerbosity) -> Option<String> {
    battery(s, tier).map(|b| m::overlay_battery(format!("{}%", b.percent)))
}

/// The platform's own lines that `tier` and the view show.
#[cfg(any(test, feature = "l10n"))]
fn extras(
    s: &StatsSnapshot,
    tier: StatsVerbosity,
    advanced: bool,
) -> impl Iterator<Item = HudLine> + '_ {
    s.extras
        .iter()
        .filter(move |e| tier >= e.tier && (advanced || !e.advanced_only))
        .map(|e| HudLine::new(e.role, e.text.clone()))
}

/// The link every frame is paced at, in one line a player can read, with why: both ends'
/// ports, a measurement, or nothing yet. Never more than this device's own wired port.
/// `shape` names the wake shape when it is on; `small_buffer_kb` the receive buffer while the
/// socket drops packets.
#[cfg(any(test, feature = "l10n"))]
pub fn link_line(
    host: crate::quic::LinkFacts,
    client: crate::quic::LinkFacts,
    (link_kbps, source): (u32, crate::abr::LinkSource),
    shape: crate::abr::Shape,
    small_buffer_kb: Option<u32>,
) -> String {
    use crate::abr::LinkSource;
    let rate = |kbps: u32| {
        if kbps >= 1_000_000 {
            format!("{} Gbit/s", trim(f64::from(kbps) / 1e6))
        } else {
            format!("{} Mbit/s", kbps / 1_000)
        }
    };
    let port = |mbps: u32| {
        if mbps >= 1_000 {
            format!("{} GbE", trim(f64::from(mbps) / 1e3))
        } else {
            format!("{mbps} Mbit/s Ethernet")
        }
    };
    let wired = client.kind == crate::transport::IFACE_KIND_ETHERNET && client.mbps > 0;
    let own_port_kbps = if wired {
        client.mbps.saturating_mul(1_000)
    } else {
        u32::MAX
    };
    let rate = rate(link_kbps.min(own_port_kbps));
    let mut out = match source {
        LinkSource::Ports => m::overlay_link_ports(&rate, port(host.mbps), port(client.mbps)),
        LinkSource::Measured if client.kind == crate::transport::IFACE_KIND_WIFI => {
            m::overlay_link_measured_wifi(&rate)
        }
        LinkSource::Measured => m::overlay_link_measured(&rate),
        LinkSource::Floor => m::overlay_link_unmeasured(&rate),
    };
    if shape == crate::abr::Shape::Wake {
        out += &format!(" \u{00b7} {}", m::overlay_link_wake_shape());
    }
    if let Some(kb) = small_buffer_kb {
        out += &format!(" \u{00b7} {}", m::overlay_link_small_buffer(kb));
    }
    out
}

/// What a player reads while Automatic holds PyroWave at its quality floor of `floor_kbps`.
#[cfg(any(test, feature = "l10n"))]
pub fn quality_floor_line(floor_kbps: u32) -> String {
    m::overlay_pyrowave_floor(crate::pyrowave::BPP_FLOOR, floor_kbps / 1_000)
}

/// One decimal, none when it is zero: `2.5`, `1`, `10`.
#[cfg(any(test, feature = "l10n"))]
fn trim(v: f64) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map_or(s.clone(), str::to_string)
}

/// Lines as one string: `sep` between them.
pub fn join(lines: &[HudLine], sep: &str) -> String {
    lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

/// `<role code>\t<text>\n` per line: the form that crosses the C ABI, JNI and wasm.
pub fn encode_lines(lines: &[HudLine]) -> String {
    let mut out = String::new();
    for l in lines {
        out.push(char::from(b'0' + l.role as u8));
        out.push('\t');
        out.push_str(&l.text);
        out.push('\n');
    }
    out
}

#[cfg(any(test, feature = "l10n"))]
fn ms(us: u32) -> String {
    format!("{:.1}", f64::from(us) / 1000.0)
}

#[cfg(any(test, feature = "l10n"))]
fn fps(v: f64) -> String {
    format!("{v:.0} fps")
}

#[cfg(any(test, feature = "l10n"))]
fn mbps(v: f64) -> String {
    format!("{v:.1} Mb/s")
}

#[cfg(any(test, feature = "l10n"))]
fn line(role: Role, fields: Vec<String>) -> HudLine {
    HudLine {
        role,
        text: fields.join(" · "),
        fields,
    }
}

#[cfg(any(test, feature = "l10n"))]
fn text(role: Role, text: String) -> HudLine {
    HudLine::new(role, text)
}

#[cfg(any(test, feature = "l10n"))]
fn mode(s: &StatsSnapshot) -> Vec<String> {
    let (size, hz, host) = mode_parts(s);
    let mut out = vec![format!("{size}@{hz}")];
    out.extend(host);
    out
}

/// The picture's size, the refresh rate in hertz, and the host's own size when it scales the
/// picture down.
#[cfg(any(test, feature = "l10n"))]
fn mode_parts(s: &StatsSnapshot) -> (String, String, Option<String>) {
    // Only a picture the host scaled down: a decoder's padded output is not one.
    let smaller =
        |(w, h): (u32, u32)| w <= s.width && h <= s.height && (w, h) != (s.width, s.height);
    let hz = crate::config::hz_label(s.millihz());
    match s.picture.filter(|&p| smaller(p)) {
        Some((w, h)) => (
            format!("{w}×{h}"),
            hz,
            Some(m::overlay_host_renders(s.width, s.height)),
        ),
        None => (format!("{}×{}", s.width, s.height), hz, None),
    }
}

/// Why Automatic is running below where it was, while that still holds, and how often
/// loss needed a repair in the last minute: a climbing count is a link not recovering.
#[cfg(any(test, feature = "l10n"))]
fn rate_cut(s: &StatsSnapshot) -> Option<String> {
    (s.rate_cut.filter(|_| s.auto_rate)).map(|c| {
        format!(
            "{} · {}",
            c.label(),
            m::overlay_loss_repairs(s.rfis_last_min)
        )
    })
}

/// What sets the rate, as the host that decides it says. A code this build has no words for
/// shows the rate alone.
#[cfg(any(test, feature = "l10n"))]
fn rate_line(s: &StatsSnapshot) -> Option<HudLine> {
    use crate::quic::RateReason as R;
    let l = s.rate_line?;
    let rate = format!("{} Mbit/s", trim(f64::from(l.bitrate_kbps) / 1e3));
    let Some(reason) = l.reason() else {
        return Some(text(Role::Muted, rate));
    };
    let words = match reason {
        R::NoReports => m::overlay_rate_no_reports().into(),
        R::LinkBelowMode => m::overlay_rate_link_below_mode().into(),
        R::HostLate => m::overlay_rate_host_late().into(),
        R::LinkBehind => m::overlay_rate_link_behind().into(),
        R::LinkLoses => m::overlay_rate_link_loses(trim(f64::from(l.loss_ppm) / 1e4)),
        R::EncoderSlow => m::overlay_rate_encoder_slow().into(),
        R::DecoderSlow => m::overlay_rate_decoder_slow().into(),
        R::PictureFull => m::overlay_rate_picture_full().into(),
        R::Link => m::overlay_rate_limit_link(rate),
        R::Encoder => m::overlay_rate_limit_encoder(rate),
        R::Decoder => m::overlay_rate_limit_decoder(rate),
        R::Mode => m::overlay_rate_limit_mode(rate),
        R::FixedLink => m::overlay_rate_fixed_link(rate),
        R::FixedEncoder => m::overlay_rate_fixed_encoder(rate),
        R::FixedDecoder => m::overlay_rate_fixed_decoder(rate),
    };
    let calm = [R::PictureFull, R::Link, R::Encoder, R::Decoder, R::Mode].contains(&reason);
    Some(text(if calm { Role::Muted } else { Role::Warn }, words))
}

#[cfg(any(test, feature = "l10n"))]
fn target(s: &StatsSnapshot) -> Option<String> {
    (s.target_kbps > 0).then(|| {
        let mb = format!("{:.0} Mb/s", f64::from(s.target_kbps) / 1000.0);
        if s.auto_rate {
            m::overlay_target_auto(mb)
        } else {
            m::overlay_target(mb)
        }
    })
}

/// Codec and depth, decoder, HDR, chroma: what decodes what.
#[cfg(any(test, feature = "l10n"))]
fn media_fields(s: &StatsSnapshot, out: &mut Vec<String>) {
    out.extend(codec_field(s));
    out.extend(decoder_field(s));
    out.extend(s.hdr.tag().map(String::from));
    out.extend(chroma_field(s));
}

#[cfg(any(test, feature = "l10n"))]
fn codec_field(s: &StatsSnapshot) -> Option<String> {
    let mut codec = s.codec.clone();
    if s.bit_depth > 0 {
        if !codec.is_empty() {
            codec.push(' ');
        }
        codec.push_str(&format!("{}-bit", s.bit_depth));
    }
    (!codec.is_empty()).then_some(codec)
}

#[cfg(any(test, feature = "l10n"))]
fn decoder_field(s: &StatsSnapshot) -> Option<String> {
    (!s.decoder.is_empty()).then(|| s.decoder.clone())
}

#[cfg(any(test, feature = "l10n"))]
fn chroma_field(s: &StatsSnapshot) -> Option<String> {
    match (s.asked_444, s.chroma_444) {
        (_, true) => Some("4:4:4".into()),
        (true, false) => Some("4:4:4→4:2:0".into()),
        _ => None,
    }
}

/// 44.1 kHz family in tenths, from integer parts so no locale can print a comma.
#[cfg(any(test, feature = "l10n"))]
fn khz(rate_hz: u32) -> String {
    let tenths = rate_hz % 1000 / 100;
    if tenths == 0 {
        format!("{} kHz", rate_hz / 1000)
    } else {
        format!("{}.{} kHz", rate_hz / 1000, tenths)
    }
}

/// The resolved lossless format. Silent on Opus, and when the host reported no format.
#[cfg(any(test, feature = "l10n"))]
fn audio_format(s: &StatsSnapshot) -> Option<HudLine> {
    if !s.audio_lossless || s.audio_rate_hz == 0 || s.audio_bits == 0 {
        return None;
    }
    let mut t = m::overlay_audio_lossless(khz(s.audio_rate_hz), s.audio_bits);
    match s.audio_channels {
        6 => t.push_str(" · 5.1"),
        8 => t.push_str(" · 7.1"),
        _ => {}
    }
    Some(text(Role::Muted, t))
}

#[cfg(any(test, feature = "l10n"))]
fn audio_buffer(s: &StatsSnapshot) -> Option<HudLine> {
    if s.audio_buffer_ms == 0 {
        return None;
    }
    let mut t = m::overlay_audio_buffer(format!("{} ms", s.audio_buffer_ms));
    if s.av_offset_ms != 0 {
        let offset = m::overlay_av_offset(format!("{:+} ms", s.av_offset_ms));
        t.push_str(&format!(" · {offset}"));
    }
    Some(text(Role::Muted, t))
}

#[cfg(any(test, feature = "l10n"))]
fn mic(s: &StatsSnapshot) -> Option<HudLine> {
    if s.mic_sent == 0 && s.mic_dropped == 0 {
        return None;
    }
    let mut t = m::overlay_mic(format!("{:.0} f/s", f64::from(s.mic_sent) / s.secs()));
    if s.mic_dropped > 0 {
        t.push_str(&format!(" · {}", m::overlay_mic_dropped(s.mic_dropped)));
    }
    Some(text(Role::Muted, t))
}

#[cfg(any(test, feature = "l10n"))]
fn host_load(s: &StatsSnapshot) -> Option<HudLine> {
    let mut f = Vec::new();
    f.extend((s.host_load.gpu_pct).map(|v| m::overlay_host_gpu(format!("{v}%"))));
    f.extend((s.host_load.cpu_pct).map(|v| m::overlay_host_cpu(format!("{v}%"))));
    (!f.is_empty()).then(|| line(Role::Muted, f))
}

/// `(p50, p95, endpoint)` with the OS floor shaved where the platform asks for it.
fn headline(s: &StatsSnapshot) -> Option<(u32, u32, Endpoint)> {
    let ep = s.endpoint()?;
    let floor = s.floor_us(|f| f.p50_us);
    Some(match ep {
        Endpoint::OnGlass | Endpoint::Displayed => (
            s.e2e.p50_us.saturating_sub(floor),
            s.e2e.p95_us.saturating_sub(floor),
            ep,
        ),
        Endpoint::Decoded => (s.e2e_decoded.p50_us, s.e2e_decoded.p95_us, ep),
        Endpoint::Received => (s.host_net.p50_us, s.host_net.p95_us, ep),
    })
}

/// One view's latency stages, µs. `None` is a stage this window did not measure, or one the
/// view does not have.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Stages {
    pub host_us: Option<u32>,
    pub network_us: Option<u32>,
    /// Host and network together, while the host does not say its own share.
    pub host_network_us: Option<u32>,
    pub decode_us: Option<u32>,
    pub display_us: Option<u32>,
}

/// The stages that tile the headline interval up to `ep`, as p50s. They sum only roughly:
/// percentiles are not additive, and the headline is measured directly.
fn advanced_stages(s: &StatsSnapshot, ep: Endpoint) -> Stages {
    let p50 = |x: &Summary| x.is_measured().then_some(x.p50_us);
    let host_us = p50(&s.host);
    let past_receipt = ep != Endpoint::Received;
    let shown = matches!(ep, Endpoint::Displayed | Endpoint::OnGlass);
    let floor = s.floor_us(|f| f.p50_us);
    Stages {
        host_us,
        network_us: host_us.map(|_| s.net.p50_us),
        host_network_us: p50(&s.host_net).filter(|_| host_us.is_none() && past_receipt),
        decode_us: p50(&s.decode).filter(|_| past_receipt && !s.decode_overlaps_display),
        display_us: p50(&s.display)
            .filter(|_| shown)
            .map(|d| d.saturating_sub(floor)),
    }
}

/// `display` split as p50s: pace, latch, and the compositor's share where one is measured.
/// `None` with the floor shaved: `display` is then pace alone, and a split counts latch twice.
#[cfg(any(test, feature = "l10n"))]
fn display_split(s: &StatsSnapshot) -> Option<(u32, u32, Option<u32>)> {
    let split = s.floor_us(|f| f.p50_us) == 0 && s.pace.is_measured() && s.latch.is_measured();
    let os = s.os_floor.is_measured().then_some(s.os_floor.p50_us);
    split.then_some((s.pace.p50_us, s.latch.p50_us, os))
}

/// [`advanced_stages`] written as a sum.
#[cfg(any(test, feature = "l10n"))]
fn equation(s: &StatsSnapshot, ep: Endpoint) -> Option<HudLine> {
    let st = advanced_stages(s, ep);
    let mut terms = Vec::new();
    terms.extend(st.host_us.map(|v| m::overlay_host(ms(v))));
    terms.extend(st.network_us.map(|v| m::overlay_network(ms(v))));
    terms.extend(st.host_network_us.map(|v| m::overlay_host_network(ms(v))));
    terms.extend(st.decode_us.map(|v| m::overlay_decode(ms(v))));
    if let Some(d) = st.display_us {
        let mut t = m::overlay_display(ms(d));
        if let Some((pace, latch, os)) = display_split(s) {
            let mut parts = vec![m::overlay_pace(ms(pace)), m::overlay_latch(ms(latch))];
            parts.extend(os.map(|v| m::overlay_os_floor(ms(v))));
            t.push_str(&format!(" ({})", parts.join(" + ")));
        }
        terms.push(t);
    }
    if terms.is_empty() {
        return None;
    }
    let mut t = format!("= {}", terms.join(" + "));
    if let Some(p) = s.presented_fps() {
        t.push_str(&format!(" · {}", m::overlay_presented(format!("{p:.0}"))));
    }
    Some(text(Role::Detail, t))
}

/// A decode that runs inside `display`, named apart from the sum it is not part of.
#[cfg(any(test, feature = "l10n"))]
fn decode_inside_display(s: &StatsSnapshot) -> Option<HudLine> {
    let shown = s.decode_overlaps_display && s.decode.is_measured() && s.decode.p50_us > 0;
    shown.then(|| {
        text(
            Role::Detail,
            m::overlay_decode_inside_display(
                format!("{} ms", ms(s.decode.p50_us)),
                u64::from(s.decode.n),
            ),
        )
    })
}

/// The OS floor taken off the headline and `display`.
#[cfg(any(test, feature = "l10n"))]
fn excluded_floor(s: &StatsSnapshot) -> Option<HudLine> {
    let floor = s.floor_us(|f| f.p50_us);
    (floor > 0).then(|| text(Role::Muted, m::overlay_os_present_excluded(ms(floor))))
}

#[cfg(any(test, feature = "l10n"))]
fn clock_suspect(s: &StatsSnapshot) -> Option<HudLine> {
    (s.skew_trimmed > 0).then(|| {
        let rate = format!("{:.0}", f64::from(s.skew_trimmed) / s.secs());
        text(Role::Warn, m::overlay_clock_suspect(rate))
    })
}

/// The glanceable fields of either view, in reading order.
#[cfg(any(test, feature = "l10n"))]
fn compact_fields(s: &StatsSnapshot, advanced: bool) -> Vec<String> {
    let mut f = vec![fps(s.received_fps())];
    if advanced {
        f.extend(headline(s).map(|(p50, _, _)| format!("{} ms", ms(p50))));
        f.push(mbps(s.mbps()));
    } else {
        f.push(mbps(s.mbps()));
        let decode = standard_stages(s).decode_us;
        f.extend(decode.map(|d| m::overlay_decode(format!("{} ms", ms(d)))));
    }
    if s.lost > 0 {
        f.push(s.lost_label());
    }
    f.extend(s.preset.clone());
    f
}

#[cfg(any(test, feature = "l10n"))]
fn advanced_lines(s: &StatsSnapshot, tier: StatsVerbosity) -> Vec<HudLine> {
    let head = headline(s);
    let mut out = Vec::new();
    let detailed = tier == StatsVerbosity::Detailed;
    let mut l1 = mode(s);
    l1.extend([fps(s.received_fps()), mbps(s.mbps())]);
    if detailed {
        l1.extend(target(s));
        media_fields(s, &mut l1);
    }
    l1.extend(s.preset.clone());
    l1.extend(screen_field(s));
    l1.extend(battery_field(s, tier));
    out.push(line(Role::Primary, l1));
    if let Some((p50, p95, ep)) = head {
        let mut t = format!(
            "{} · {} p95 · {}",
            m::overlay_end_to_end(format!("{} ms", ms(p50))),
            ms(p95),
            ep.label()
        );
        if s.same_host_clock {
            t.push(' ');
            t.push_str(m::overlay_same_host_clock());
        }
        out.push(text(Role::Primary, t));
    }
    if detailed {
        out.extend(head.and_then(|(_, _, ep)| equation(s, ep)));
        out.extend(decode_inside_display(s));
        if s.host_queue.is_measured() {
            out.push(text(
                Role::Detail,
                m::overlay_host_stages(
                    ms(s.host_queue.p50_us),
                    ms(s.host_encode.p50_us),
                    ms(s.host_xfer.p50_us),
                    ms(s.host_pace.p50_us),
                ),
            ));
        }
        out.extend(excluded_floor(s));
        if let Some(r) = s.rtt_us {
            out.push(text(Role::Muted, m::overlay_rtt(format!("{} ms", ms(r)))));
        }
        out.extend(clock_suspect(s));
        out.extend(mic(s));
        out.extend(audio_buffer(s));
        out.extend(host_load(s));
    }
    out.extend(audio_format(s));
    let mut counters = Vec::new();
    if s.lost > 0 {
        counters.push(match s.lost_share() {
            Some(p) => m::overlay_lost(format!("{} ({p:.1}%)", s.lost)),
            None => m::overlay_lost(s.lost),
        });
    }
    if detailed {
        match s.skipped {
            Some(k) if k > 0 && s.skipped_overflow > 0 => {
                counters.push(m::overlay_skipped_overflow(k, s.skipped_overflow))
            }
            Some(k) if k > 0 => counters.push(m::overlay_skipped(k)),
            _ => {}
        }
        if s.fec > 0 {
            counters.push(format!("FEC {}", s.fec));
        }
    }
    counters.extend(rate_cut(s));
    if !counters.is_empty() {
        let role = if s.lost > 0 || rate_cut(s).is_some() {
            Role::Warn
        } else {
            Role::Detail
        };
        out.push(line(role, counters));
    }
    out.extend(rate_line(s));
    out
}

/// Moonlight's slice, read from [`MoonlightStats`], as means. A figure the platform or an older
/// host does not stamp falls back to the nearest full span, which is never shorter.
fn standard_stages(s: &StatsSnapshot) -> Stages {
    let ml = &s.moonlight;
    let mean = |x: &Summary| x.is_measured().then_some(x.mean_us);
    // Without a render stamp: the queue delay alone, else decoded → present submit, else
    // decoded → shown without the OS floor.
    let display_us = if ml.render.is_measured() {
        Some(ml.queue.mean_us + ml.render.mean_us)
    } else {
        let floor = mean(&s.os_floor).unwrap_or(0);
        let shown = mean(&s.display).map(|d| d.saturating_sub(floor));
        mean(&ml.queue).or(mean(&s.pace)).or(shown)
    };
    Stages {
        host_us: mean(standard_host(s)),
        decode_us: mean(&ml.decode).or(mean(&s.decode)),
        display_us,
        ..Stages::default()
    }
}

fn standard_host(s: &StatsSnapshot) -> &Summary {
    if s.moonlight.host.is_measured() {
        &s.moonlight.host
    } else {
        &s.host
    }
}

#[cfg(any(test, feature = "l10n"))]
fn standard_lines(s: &StatsSnapshot, tier: StatsVerbosity) -> Vec<HudLine> {
    let mut out = Vec::new();
    let mut l1 = mode(s);
    media_fields(s, &mut l1);
    l1.extend(s.preset.clone());
    l1.extend(screen_field(s));
    l1.extend(battery_field(s, tier));
    out.push(line(Role::Primary, l1));

    let mut rates = vec![m::overlay_received(fps(s.received_fps()))];
    if let Some(d) = s.decoded_fps() {
        rates.push(m::overlay_decoded(format!("{d:.0}")));
    }
    if let Some(p) = s.presented_fps() {
        rates.push(m::overlay_presented(format!("{p:.0}")));
    }
    rates.push(mbps(s.mbps()));
    out.push(line(Role::Detail, rates));

    let st = standard_stages(s);
    let mut times = Vec::new();
    if let Some(h) = st.host_us {
        times.push(m::overlay_host(format!("{} ms", ms(h))));
    }
    if let Some(d) = st.decode_us {
        times.push(m::overlay_decode(format!("{} ms", ms(d))));
    }
    if let Some(d) = st.display_us {
        times.push(m::overlay_display(format!("{} ms", ms(d))));
    }
    if !times.is_empty() {
        let t = format!("{} {}", times.join(" · "), m::overlay_avg_tag());
        out.push(text(Role::Detail, t));
    }

    let mut link = vec![s.lost_label()];
    if let Some(p) = s.skipped_pct() {
        link.push(m::overlay_skipped(format!("{p:.1}%")));
    }
    if let Some(r) = s.rtt_us {
        link.push(m::overlay_rtt(format!("{} ms", ms(r))));
    }
    out.push(line(
        if s.lost > 0 { Role::Warn } else { Role::Detail },
        link,
    ));

    if tier == StatsVerbosity::Detailed {
        let mut spread = Vec::new();
        let (host, ml) = (standard_host(s), &s.moonlight);
        if host.is_measured() {
            spread.push(m::overlay_host_min_max(ms(host.min_us), ms(host.max_us)));
        }
        if ml.render.is_measured() {
            spread.push(m::overlay_display_split(
                ms(ml.queue.mean_us),
                ms(ml.render.mean_us),
            ));
        }
        if !spread.is_empty() {
            out.push(line(Role::Detail, spread));
        }
        out.extend(target(s).map(|t| text(Role::Detail, t)));
        out.extend(mic(s));
        out.extend(audio_buffer(s));
        out.extend(host_load(s));
    }
    out.extend(audio_format(s));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apple devices already store these names; they must round-trip unchanged.
    #[test]
    fn hud_corner_reads_apples_names() {
        for c in HudCorner::ALL {
            assert_eq!(HudCorner::from_name(c.as_name()), Some(c));
        }
        assert_eq!(
            HudCorner::from_name("topTrailing"),
            Some(HudCorner::TopRight)
        );
        assert_eq!(HudCorner::from_name(""), None);
        assert_eq!(HudCorner::from_name("middle"), None);
        assert!(HudCorner::BottomRight.right() && HudCorner::BottomRight.bottom());
        assert!(!HudCorner::TopLeft.right() && !HudCorner::TopLeft.bottom());
    }

    #[test]
    fn stats_scale_clamps_and_reads_zero_as_default() {
        assert_eq!(stats_scale(100), 1.0);
        assert_eq!(stats_scale(150), 1.5);
        assert_eq!(stats_scale(0), 1.0);
        assert_eq!(stats_scale(10), 0.75);
        assert_eq!(stats_scale(900), 2.0);
    }

    #[test]
    fn rank_is_len_times_pct_clamped() {
        let hundred: Vec<u32> = (0..100).collect();
        assert_eq!(rank(&hundred, 50), 50);
        assert_eq!(rank(&hundred, 99), 99);
        assert_eq!(rank(&hundred, 100), 99);
        assert_eq!(rank(&[7u32], 95), 7);
    }

    fn sum(n: u32, p50_us: u32, p95_us: u32) -> Summary {
        Summary {
            n,
            mean_us: p50_us,
            min_us: p50_us,
            max_us: p95_us,
            p50_us,
            p95_us,
            p99_us: p95_us,
        }
    }

    /// The desktop shape: glass stamps, 0xCF stages, a synchronous decode rung.
    fn desktop() -> StatsSnapshot {
        StatsSnapshot {
            window_ms: 1000,
            width: 1920,
            height: 1080,
            refresh_hz: 120,
            codec: "HEVC".into(),
            bit_depth: 10,
            hdr: Hdr::ToneMapped,
            decoder: "native-vulkan".into(),
            received: 120,
            bytes: 3_037_500,
            decoded: Some(120),
            presented: Some(119),
            e2e: sum(119, 6400, 9100),
            e2e_decoded: sum(120, 4000, 6000),
            host_net: sum(120, 2100, 3000),
            host: sum(120, 1200, 1800),
            net: sum(120, 900, 1200),
            decode: sum(120, 1800, 2500),
            display: sum(119, 1100, 1500),
            host_queue: sum(120, 300, 400),
            host_encode: sum(120, 500, 700),
            host_xfer: sum(120, 100, 200),
            host_pace: sum(120, 300, 400),
            moonlight: MoonlightStats {
                host: sum(120, 900, 1400),
                decode: sum(120, 600, 900),
                queue: sum(119, 1400, 1700),
                render: sum(119, 300, 500),
            },
            on_glass: true,
            lost: 3,
            fec: 0,
            ..StatsSnapshot::default()
        }
    }

    fn texts(s: &StatsSnapshot, tier: StatsVerbosity, advanced: bool) -> Vec<String> {
        format(s, tier, advanced)
            .into_iter()
            .map(|l| l.text)
            .collect()
    }

    fn all(s: &StatsSnapshot, tier: StatsVerbosity, advanced: bool) -> String {
        join(&format(s, tier, advanced), "\n")
    }

    #[test]
    fn a_line_hands_over_the_fields_it_joins() {
        let s = desktop();
        for advanced in [false, true] {
            for tier in StatsVerbosity::ALL {
                for line in format(&s, tier, advanced) {
                    assert_eq!(line.fields.join(" · "), line.text, "{tier:?} {advanced}");
                }
            }
        }
        let head = &format(&s, StatsVerbosity::Detailed, true)[0];
        assert_eq!(head.fields[..2], ["1920×1080@120", "120 fps"]);
        assert!(head.fields.contains(&s.decoder));
    }

    #[test]
    fn advanced_tiers_on_the_desktop_shape() {
        let s = desktop();
        use StatsVerbosity::*;
        assert!(format(&s, Off, true).is_empty());
        assert_eq!(
            texts(&s, Compact, true),
            ["120 fps · 6.4 ms · 24.3 Mb/s · lost 2.4%"]
        );
        assert_eq!(
            texts(&s, Normal, true),
            [
                "1920×1080@120 · 120 fps · 24.3 Mb/s",
                "end-to-end 6.4 ms p50 · 9.1 p95 · capture→on-glass",
                "lost 3 (2.4%)",
            ]
        );
        let detailed = texts(&s, Detailed, true);
        assert_eq!(
            detailed[0],
            "1920×1080@120 · 120 fps · 24.3 Mb/s · HEVC 10-bit · native-vulkan · HDR→SDR"
        );
        assert_eq!(
            detailed[2],
            "= host 1.2 + network 0.9 + decode 1.8 + display 1.1 · presented 119"
        );
        assert!(detailed.contains(&"host: queue 0.3 · encode 0.5 · xfer 0.1 · pace 0.3 ms".into()));
        assert_eq!(detailed.last().unwrap(), "lost 3 (2.4%)");
    }

    #[test]
    fn glass_stamps_split_display_into_pace_and_latch() {
        let mut s = desktop();
        s.display = sum(119, 12_400, 14_000);
        s.pace = sum(119, 1100, 1300);
        s.latch = sum(119, 11_300, 12_000);
        assert!(all(&s, StatsVerbosity::Detailed, true)
            .contains("display 12.4 (pace 1.1 + latch 11.3)"));
        // Without glass stamps the unsplit figure stands alone rather than a zero latch.
        s.latch = Summary::default();
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("pace 1.1"));
    }

    /// A desktop compositor's share is named, not shaved: the headline stays the glass truth.
    #[test]
    fn a_measured_compositor_floor_is_named_beside_latch() {
        let mut s = desktop();
        s.display = sum(119, 12_400, 14_000);
        s.pace = sum(119, 400, 600);
        s.latch = sum(119, 1_200, 1_500);
        s.os_floor = sum(119, 10_800, 12_000);
        let text = all(&s, StatsVerbosity::Detailed, true);
        assert!(
            text.contains("display 12.4 (pace 0.4 + latch 1.2 + os floor 10.8)"),
            "{text}"
        );
    }

    #[test]
    fn a_gpu_done_stamp_splits_latch_from_the_floor() {
        let st = Stats::new(Arc::new(AtomicI64::new(0)));
        st.set_enabled(true, &Counters::default());
        // decoded → submitted 400 µs → GPU done 1.6 ms → glass 12.4 ms.
        st.note_displayed_split(
            1,
            1_000_000_000,
            1_000_400_000,
            1_001_600_000,
            1_012_400_000,
        );
        // A GPU stamp before the submit cannot split: latch stays submit → glass.
        st.note_displayed_split(
            2,
            2_000_000_000,
            2_000_400_000,
            2_000_100_000,
            2_012_400_000,
        );
        let s = st.drain(&Counters::default());
        assert_eq!(s.pace.n, 2);
        assert_eq!(s.latch.n, 2);
        assert_eq!(s.os_floor.n, 1);
        assert_eq!(s.os_floor.max_us, 10_800);
        assert_eq!(s.latch.max_us, 12_000);
    }

    #[test]
    fn an_overlapping_decode_leaves_the_equation_and_says_so() {
        let mut s = desktop();
        s.decode_overlaps_display = true;
        s.decode = sum(1, 1800, 1800);
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(d.contains("= host 1.2 + network 0.9 + display 1.1"), "{d}");
        assert!(d.contains("\ndecode 1.8 ms (1 sample, inside display — not additive)"));
        // A fence wait that timed out is no measurement, not an instant decode.
        s.decode = sum(1, 0, 0);
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("decode"));
    }

    #[test]
    fn an_old_host_keeps_the_combined_stage() {
        let mut s = desktop();
        s.host = Summary::default();
        s.net = Summary::default();
        s.host_queue = Summary::default();
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(
            d.contains("= host+network 2.1 + decode 1.8 + display 1.1"),
            "{d}"
        );
        assert!(!d.contains("host:"));
    }

    /// iOS, tvOS and Android: the OS present floor comes off the headline and `display`,
    /// and Detailed names what came off.
    #[test]
    fn a_shaved_floor_is_named() {
        let mut s = desktop();
        s.on_glass = false;
        s.shave_os_floor = true;
        s.e2e = sum(119, 30_900, 35_000);
        s.display = sum(119, 19_000, 21_000);
        s.pace = sum(119, 2300, 2600);
        s.latch = sum(119, 16_700, 17_000);
        s.os_floor = sum(119, 16_700, 17_000);
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(
            d.contains("end-to-end 14.2 ms p50 · 18.3 p95 · capture→displayed"),
            "{d}"
        );
        assert!(d.contains("+ display 2.3 ·"), "shaved, and no split: {d}");
        assert!(d.contains("\nos present +16.7 excluded (display pipeline minimum)"));
        assert_eq!(
            texts(&s, StatsVerbosity::Compact, true)[0],
            "120 fps · 14.2 ms · 24.3 Mb/s · lost 2.4%"
        );
        assert!(!all(&s, StatsVerbosity::Normal, true).contains("os present"));
    }

    #[test]
    fn the_headline_stops_where_the_window_stopped() {
        let mut s = desktop();
        s.e2e = Summary::default();
        s.display = Summary::default();
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(
            d.contains("end-to-end 4.0 ms p50 · 6.0 p95 · capture→decoded"),
            "{d}"
        );
        assert!(d.contains("= host 1.2 + network 0.9 + decode 1.8"));
        assert!(!d.contains("display"));

        // Apple's fallback presenter and webOS: nothing past receipt.
        s.e2e_decoded = Summary::default();
        s.decode = Summary::default();
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(
            d.contains("end-to-end 2.1 ms p50 · 3.0 p95 · capture→received"),
            "{d}"
        );
        assert!(d.contains("= host 1.2 + network 0.9"));
        s.host = Summary::default();
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("= "));

        s.host_net = Summary::default();
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("end-to-end"));
    }

    #[test]
    fn an_unmeasured_offset_says_so_once() {
        let mut s = desktop();
        s.same_host_clock = true;
        let n = all(&s, StatsVerbosity::Detailed, true);
        assert_eq!(n.matches("(same-host clock)").count(), 1);
        assert!(n.contains("capture→on-glass (same-host clock)"));
    }

    #[test]
    fn a_lying_clock_is_flagged() {
        let mut s = desktop();
        s.skew_trimmed = 40;
        s.window_ms = 2000;
        let d = texts(&s, StatsVerbosity::Detailed, true);
        let warn = format(&s, StatsVerbosity::Detailed, true)
            .into_iter()
            .find(|l| l.role == Role::Warn && l.text.starts_with("clock"))
            .unwrap();
        assert_eq!(
            warn.text,
            "clock offset suspect — 20/s impossible samples trimmed · end-to-end and host+network unreliable"
        );
        assert!(d.len() > 3);
    }

    #[test]
    fn detailed_names_target_and_chroma() {
        let mut s = desktop();
        let l1 = |s: &StatsSnapshot| texts(s, StatsVerbosity::Detailed, true)[0].clone();
        s.target_kbps = 200_000;
        assert!(l1(&s).contains("24.3 Mb/s · target 200 Mb/s · HEVC"));
        s.auto_rate = true;
        s.target_kbps = 20_000;
        assert!(l1(&s).contains("target 20 Mb/s (auto)"));
        assert!(!texts(&s, StatsVerbosity::Normal, true)[0].contains("target"));
        (s.asked_444, s.chroma_444) = (true, true);
        assert!(l1(&s).ends_with("· 4:4:4"));
        s.chroma_444 = false;
        assert!(l1(&s).ends_with("· 4:4:4→4:2:0"));
        s.asked_444 = false;
        assert!(!l1(&s).contains("4:4:4"));
    }

    #[test]
    fn hdr_tags() {
        let mut s = desktop();
        for (hdr, tag) in [
            (Hdr::Hdr, " · HDR"),
            (Hdr::ToneMapped, " · HDR→SDR"),
            (Hdr::Untonemapped, " · HDR→SDR (raw)"),
        ] {
            s.hdr = hdr;
            assert!(texts(&s, StatsVerbosity::Detailed, true)[0].ends_with(tag));
        }
        s.hdr = Hdr::Sdr;
        assert!(!texts(&s, StatsVerbosity::Detailed, true)[0].contains("HDR"));
    }

    #[test]
    fn the_preset_closes_the_first_line_at_every_tier() {
        let mut s = desktop();
        s.preset = Some("Work".into());
        for adv in [false, true] {
            for tier in [
                StatsVerbosity::Compact,
                StatsVerbosity::Normal,
                StatsVerbosity::Detailed,
            ] {
                assert!(
                    texts(&s, tier, adv)[0].ends_with(" · Work"),
                    "{tier:?} {adv}"
                );
            }
        }
        s.preset = None;
        assert!(!all(&s, StatsVerbosity::Normal, true).contains(" ·  "));
    }

    #[test]
    fn audio_lines() {
        let mut s = desktop();
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("audio"));
        s.audio_lossless = true;
        s.audio_rate_hz = 96_000;
        s.audio_bits = 24;
        assert!(all(&s, StatsVerbosity::Normal, true).contains("\naudio lossless 96 kHz / 24-bit"));
        assert!(all(&s, StatsVerbosity::Normal, false).contains("\naudio lossless 96 kHz / 24-bit"));
        assert!(!all(&s, StatsVerbosity::Compact, true).contains("audio"));
        s.audio_rate_hz = 44_100;
        s.audio_channels = 6;
        assert!(all(&s, StatsVerbosity::Normal, true)
            .contains("audio lossless 44.1 kHz / 24-bit · 5.1"));
        s.audio_rate_hz = 176_400;
        assert!(all(&s, StatsVerbosity::Normal, true).contains("176.4 kHz"));
        s.audio_rate_hz = 0;
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("lossless"));

        s.audio_buffer_ms = 28;
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("\naudio buffer 28 ms"));
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("a/v"));
        s.av_offset_ms = 4;
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("audio buffer 28 ms · a/v +4 ms"));
        s.av_offset_ms = -3;
        assert!(all(&s, StatsVerbosity::Detailed, false).contains("a/v -3 ms"));
        assert!(!all(&s, StatsVerbosity::Normal, true).contains("audio buffer"));
    }

    #[test]
    fn mic_line_only_while_voice_goes_out() {
        let mut s = desktop();
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("mic"));
        s.mic_sent = 100;
        let d = all(&s, StatsVerbosity::Detailed, true);
        assert!(d.contains("\nmic 100 f/s") && !d.contains("dropped"));
        s.mic_dropped = 7;
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("mic 100 f/s · dropped 7"));
        assert!(!all(&s, StatsVerbosity::Normal, true).contains("mic"));
    }

    /// Automatic names why it runs lower in Advanced stats, and only while that holds.
    #[test]
    fn a_rate_cut_is_named_while_automatic_holds_it() {
        let mut s = desktop();
        s.lost = 0;
        s.auto_rate = true;
        s.rate_cut = Some(RateCut::Delay);
        let lines = format(&s, StatsVerbosity::Normal, true);
        let cut = lines
            .iter()
            .find(|l| {
                l.text
                    .contains("bitrate lowered: network delay · 0 loss repairs/min")
            })
            .expect("the cut is named at Normal");
        assert_eq!(cut.role, Role::Warn);
        s.rfis_last_min = 7;
        assert!(all(&s, StatsVerbosity::Normal, true).contains("delay · 7 loss repairs/min"));
        assert!(!all(&s, StatsVerbosity::Detailed, false).contains("lowered"));
        assert!(!all(&s, StatsVerbosity::Detailed, false).contains("repairs"));
        s.auto_rate = false;
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("lowered"));
        s.auto_rate = true;
        s.rate_cut = None;
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("lowered"));
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("repairs"));
        assert_eq!(
            RateCut::from_code(RateCut::Encoder as u8),
            Some(RateCut::Encoder)
        );
        assert_eq!(RateCut::from_code(0), None);
    }

    /// Each reason the host gives has a message of its own, and only the ones that need no
    /// action are calm. An unknown one leaves the rate.
    #[test]
    fn the_hosts_line_says_what_sets_the_rate() {
        use crate::quic::{RateLine, RateReason as R};
        let said = |code: u8| {
            let mut s = desktop();
            s.rate_line = Some(RateLine {
                code,
                bitrate_kbps: 94_500,
                loss_ppm: 6_000,
            });
            let lines = format(&s, StatsVerbosity::Normal, true);
            assert!(!all(&s, StatsVerbosity::Compact, true).contains("94.5"));
            let last = lines.last().unwrap();
            (last.role, last.text.clone())
        };
        let rate = "94.5 Mbit/s";
        for (reason, role, words) in [
            (
                R::NoReports,
                Role::Warn,
                m::overlay_rate_no_reports().into(),
            ),
            (
                R::LinkBelowMode,
                Role::Warn,
                m::overlay_rate_link_below_mode().into(),
            ),
            (R::HostLate, Role::Warn, m::overlay_rate_host_late().into()),
            (
                R::LinkBehind,
                Role::Warn,
                m::overlay_rate_link_behind().into(),
            ),
            (R::LinkLoses, Role::Warn, m::overlay_rate_link_loses("0.6")),
            (
                R::EncoderSlow,
                Role::Warn,
                m::overlay_rate_encoder_slow().into(),
            ),
            (
                R::DecoderSlow,
                Role::Warn,
                m::overlay_rate_decoder_slow().into(),
            ),
            (
                R::PictureFull,
                Role::Muted,
                m::overlay_rate_picture_full().into(),
            ),
            (R::Link, Role::Muted, m::overlay_rate_limit_link(rate)),
            (R::Encoder, Role::Muted, m::overlay_rate_limit_encoder(rate)),
            (R::Decoder, Role::Muted, m::overlay_rate_limit_decoder(rate)),
            (R::Mode, Role::Muted, m::overlay_rate_limit_mode(rate)),
            (R::FixedLink, Role::Warn, m::overlay_rate_fixed_link(rate)),
            (
                R::FixedEncoder,
                Role::Warn,
                m::overlay_rate_fixed_encoder(rate),
            ),
            (
                R::FixedDecoder,
                Role::Warn,
                m::overlay_rate_fixed_decoder(rate),
            ),
        ] {
            assert_eq!(said(reason as u8), (role, words), "{reason:?}");
        }
        assert_eq!(said(200), (Role::Muted, rate.into()));
    }

    #[test]
    fn detailed_counters() {
        let mut s = desktop();
        s.skipped = Some(1);
        s.fec = 12;
        assert!(all(&s, StatsVerbosity::Detailed, true)
            .contains("\nlost 3 (2.4%) · skipped 1 · FEC 12"));
        assert!(all(&s, StatsVerbosity::Normal, true).ends_with("\nlost 3 (2.4%)"));
        s.skipped = Some(4);
        s.skipped_overflow = 3;
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("skipped 4 (⚠ 3 overflow)"));
        s.lost = 0;
        s.skipped = Some(0);
        s.fec = 0;
        assert!(!all(&s, StatsVerbosity::Detailed, true).contains("lost"));
        assert!(!all(&s, StatsVerbosity::Compact, true).contains("lost"));
    }

    /// A still screen sends few frames; one loss there shows as a count, not a share.
    #[test]
    fn thin_window_counts_loss() {
        let mut s = desktop();
        s.received = 4;
        s.lost = 1;
        for advanced in [true, false] {
            for tier in [
                StatsVerbosity::Compact,
                StatsVerbosity::Normal,
                StatsVerbosity::Detailed,
            ] {
                let text = all(&s, tier, advanced);
                assert!(text.contains("lost 1"), "{tier:?} {advanced}: {text}");
                assert!(!text.contains("lost 20.0%"), "{tier:?} {advanced}: {text}");
                assert!(!text.contains("(20.0%)"), "{tier:?} {advanced}: {text}");
            }
        }
        s.received = 29;
        assert!(all(&s, StatsVerbosity::Compact, true).contains("lost 3.3%"));
    }

    #[test]
    fn standard_speaks_moonlights_slice() {
        let mut s = desktop();
        s.moonlight.host.mean_us = 3100;
        s.moonlight.host.min_us = 2100;
        s.moonlight.host.max_us = 6300;
        s.moonlight.decode.mean_us = 2100;
        s.moonlight.queue.mean_us = 1200;
        s.moonlight.render.mean_us = 1100;
        s.rtt_us = Some(4200);
        s.skipped = Some(0);
        s.target_kbps = 30_000;
        s.auto_rate = true;
        use StatsVerbosity::*;
        assert_eq!(
            texts(&s, Compact, false),
            ["120 fps · 24.3 Mb/s · decode 2.1 ms · lost 2.4%"]
        );
        assert_eq!(
            texts(&s, Normal, false),
            [
                "1920×1080@120 · HEVC 10-bit · native-vulkan · HDR→SDR",
                "received 120 fps · decoded 120 · presented 119 · 24.3 Mb/s",
                "host 3.1 ms · decode 2.1 ms · display 2.3 ms (avg)",
                "lost 2.4% · skipped 0.0% · rtt 4.2 ms",
            ]
        );
        let d = texts(&s, Detailed, false);
        assert_eq!(
            d[4],
            "host min/max 2.1/6.3 ms · display queue 1.2 + render 1.1 ms (incl. vsync)"
        );
        assert_eq!(d[5], "target 30 Mb/s (auto)");
    }

    /// Standard reads Moonlight's collection alone; Advanced keeps the full spans: the compositor
    /// in display, the GPU's decode tail in decode, the paced send in host.
    #[test]
    fn standard_reads_the_moonlight_collection() {
        let mut s = desktop();
        s.display = sum(119, 12_400, 14_000);
        s.os_floor = sum(119, 10_800, 12_000);
        let n = texts(&s, StatsVerbosity::Normal, false);
        assert_eq!(n[2], "host 0.9 ms · decode 0.6 ms · display 1.7 ms (avg)");
        let d = texts(&s, StatsVerbosity::Detailed, false);
        assert_eq!(
            d[4],
            "host min/max 0.9/1.4 ms · display queue 1.4 + render 0.3 ms (incl. vsync)"
        );
        assert!(all(&s, StatsVerbosity::Compact, false).contains("decode 0.6 ms"));
        let adv = all(&s, StatsVerbosity::Detailed, true);
        assert!(adv.contains("= host 1.2 +"), "{adv}");
        assert!(adv.contains("+ decode 1.8 +"), "{adv}");
        assert!(adv.contains("display 12.4"), "{adv}");
    }

    /// A figure nothing stamps for Moonlight falls back to the full span: an older host's
    /// capture → sent, the platform's decode, decoded → present submit, else → shown less the floor.
    #[test]
    fn standard_falls_back_where_the_collection_is_unmeasured() {
        let mut s = desktop();
        s.moonlight = MoonlightStats::default();
        s.pace = sum(119, 400, 500);
        s.latch = sum(119, 700, 900);
        let n = texts(&s, StatsVerbosity::Normal, false);
        assert_eq!(n[2], "host 1.2 ms · decode 1.8 ms · display 0.4 ms (avg)");
        assert!(!all(&s, StatsVerbosity::Detailed, false).contains("display queue"));
        s.pace = Summary::default();
        s.os_floor = sum(119, 300, 400);
        let n = texts(&s, StatsVerbosity::Normal, false);
        assert_eq!(n[2], "host 1.2 ms · decode 1.8 ms · display 0.8 ms (avg)");
        // A queue delay without a render span is the whole `display`, and no split line.
        s.pace = sum(119, 400, 500);
        s.moonlight.queue = sum(119, 600, 700);
        let n = texts(&s, StatsVerbosity::Normal, false);
        assert_eq!(n[2], "host 1.2 ms · decode 1.8 ms · display 0.6 ms (avg)");
        assert!(!all(&s, StatsVerbosity::Detailed, false).contains("display queue"));
    }

    /// D2: the switch exists to hold end-to-end back, at every tier.
    #[test]
    fn standard_never_shows_end_to_end() {
        let s = desktop();
        for tier in StatsVerbosity::ALL {
            let t = all(&s, tier, false);
            assert!(
                !t.contains("end-to-end") && !t.contains("p50"),
                "{tier:?}: {t}"
            );
        }
    }

    /// D1: under jitter a mean sits above the median, so Standard never reads better than
    /// Moonlight's averages.
    #[test]
    fn standard_reports_means() {
        let mut samples = vec![1000, 1000, 1000, 1000, 9000];
        let sm = Summary::of(&mut samples);
        assert!(sm.mean_us > sm.p50_us);
        let mut s = desktop();
        s.moonlight.decode = sm;
        s.decode = sm;
        assert!(all(&s, StatsVerbosity::Normal, false).contains("decode 2.6 ms"));
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("decode 1.0"));
    }

    #[test]
    fn standard_omits_what_the_platform_cannot_see() {
        let mut s = desktop();
        s.decoded = None;
        s.presented = None;
        s.moonlight = MoonlightStats::default();
        s.host = Summary::default();
        s.decode = Summary::default();
        s.display = Summary::default();
        let n = texts(&s, StatsVerbosity::Normal, false);
        assert_eq!(n[1], "received 120 fps · 24.3 Mb/s");
        assert_eq!(n[2], "lost 2.4%");
        assert_eq!(
            texts(&s, StatsVerbosity::Compact, false),
            ["120 fps · 24.3 Mb/s · lost 2.4%"]
        );
    }

    #[test]
    fn extras_obey_tier_and_vocabulary() {
        let mut s = desktop();
        s.extras = vec![
            Extra::detail("present: fifo · vrr yes"),
            Extra {
                text: "⚠ panel 60 Hz, not 120".into(),
                tier: StatsVerbosity::Compact,
                advanced_only: false,
                role: Role::Warn,
            },
        ];
        let c = format(&s, StatsVerbosity::Compact, false);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].role, Role::Warn);
        assert!(!all(&s, StatsVerbosity::Detailed, false).contains("present:"));
        assert!(all(&s, StatsVerbosity::Detailed, true).ends_with("\n⚠ panel 60 Hz, not 120"));
        assert!(all(&s, StatsVerbosity::Detailed, true).contains("\npresent: fifo · vrr yes"));
        assert!(!all(&s, StatsVerbosity::Normal, true).contains("present:"));
    }

    #[test]
    fn the_quality_floor_names_its_bits_and_the_next_move() {
        assert_eq!(
            quality_floor_line(497_664),
            "Weak network: PyroWave is at its lowest quality (0.5 bits per pixel, 497 Mbit/s). \
             HEVC would look better on this network."
        );
    }

    /// The device's battery closes the first line while it drains, and Compact names it only
    /// at 20 % or less.
    #[test]
    fn the_battery_is_named_only_while_it_drains() {
        use StatsVerbosity::*;
        let mut s = desktop();
        let mut first = |battery: Option<(u8, bool)>, tier, advanced| {
            s.battery = battery.map(|(percent, charging)| Battery { percent, charging });
            let lines = format(&s, tier, advanced);
            assert_eq!(lines[0].fields.join(" · "), lines[0].text);
            lines[0].text.clone()
        };
        for advanced in [false, true] {
            for tier in [Normal, Detailed] {
                let t = first(Some((21, false)), tier, advanced);
                assert!(t.ends_with(" · battery 21%"), "{tier:?} {advanced}: {t}");
            }
            assert!(!first(Some((21, false)), Compact, advanced).contains("battery"));
            assert!(first(Some((20, false)), Compact, advanced).ends_with(" · battery 20%"));
            for tier in [Compact, Normal, Detailed] {
                assert!(!first(Some((5, true)), tier, advanced).contains("battery"));
                assert!(!first(None, tier, advanced).contains("battery"));
            }
        }
    }

    #[test]
    fn detailed_names_the_host_load_it_is_told() {
        let mut s = desktop();
        for advanced in [false, true] {
            s.host_load = HostLoad {
                gpu_pct: Some(97),
                cpu_pct: Some(0),
            };
            let d = texts(&s, StatsVerbosity::Detailed, advanced);
            assert!(d.contains(&"host gpu 97% · host cpu 0%".into()), "{d:?}");
            assert!(!all(&s, StatsVerbosity::Normal, advanced).contains("cpu"));
            s.host_load.gpu_pct = None;
            assert!(texts(&s, StatsVerbosity::Detailed, advanced).contains(&"host cpu 0%".into()));
            s.host_load = HostLoad::default();
            assert!(!all(&s, StatsVerbosity::Detailed, advanced).contains("cpu"));
        }
    }

    /// Every field a Normal line shows sits on some Detailed line, in both vocabularies.
    #[test]
    fn detailed_is_a_superset_of_normal() {
        let mut shapes = vec![desktop()];
        let mut a = desktop();
        a.shave_os_floor = true;
        a.os_floor = sum(119, 16_700, 17_000);
        a.skipped = Some(2);
        a.audio_lossless = true;
        a.audio_rate_hz = 48_000;
        a.audio_bits = 24;
        a.preset = Some("Game".into());
        shapes.push(a);
        let mut received_only = desktop();
        received_only.e2e = Summary::default();
        received_only.e2e_decoded = Summary::default();
        received_only.decoded = None;
        received_only.presented = None;
        received_only.same_host_clock = true;
        received_only.lost = 0;
        shapes.push(received_only);
        for s in &shapes {
            for adv in [false, true] {
                let detailed: Vec<Vec<String>> = texts(s, StatsVerbosity::Detailed, adv)
                    .iter()
                    .map(|l| l.split(" · ").map(str::to_string).collect())
                    .collect();
                for normal in texts(s, StatsVerbosity::Normal, adv) {
                    let fields: Vec<&str> = normal.split(" · ").collect();
                    assert!(
                        detailed
                            .iter()
                            .any(|d| fields.iter().all(|f| d.iter().any(|x| x == f))),
                        "{normal:?} missing from Detailed (advanced {adv})"
                    );
                }
            }
        }
    }

    #[test]
    fn lines_encode_with_their_role() {
        let lines = [
            HudLine::new(Role::Primary, "a · b".into()),
            HudLine::new(Role::Warn, "lost 3".into()),
        ];
        assert_eq!(encode_lines(&lines), "0\ta · b\n3\tlost 3\n");
        assert_eq!(Role::from_code(3), Role::Warn);
        assert_eq!(Role::from_code(9), Role::Primary);
    }

    #[test]
    fn tiers_round_trip_their_index() {
        for t in StatsVerbosity::ALL {
            assert_eq!(StatsVerbosity::from_index(t.index()), t);
        }
        assert_eq!(StatsVerbosity::from_index(77), StatsVerbosity::Normal);
        assert_eq!(StatsVerbosity::Detailed.next(), StatsVerbosity::Off);
    }

    #[test]
    fn summary_percentiles() {
        assert_eq!(Summary::of(&mut []), Summary::default());
        let one = Summary::of(&mut [7]);
        assert_eq!((one.n, one.p50_us, one.p95_us, one.mean_us), (1, 7, 7, 7));
        let two = Summary::of(&mut [9, 1]);
        assert_eq!(
            (two.min_us, two.p50_us, two.max_us, two.mean_us),
            (1, 9, 9, 5)
        );
        let mut many: Vec<u32> = (1..=1000).rev().collect();
        let m = Summary::of(&mut many);
        assert_eq!(
            (m.p50_us, m.p95_us, m.p99_us, m.min_us, m.max_us),
            (501, 951, 991, 1, 1000)
        );
    }

    const S: u64 = 1_000_000_000;

    fn stats(offset: i64) -> Stats {
        Stats::new(Arc::new(AtomicI64::new(offset)))
    }

    #[test]
    fn the_window_measures_every_stage() {
        let st = stats(5 * S as i64); // host clock runs 5 s ahead of ours
        let t0 = Instant::now();
        let host = |ms: u64| 100 * S + ms * 1_000_000; // host capture clock
        let local = |ms: u64| 95 * S + ms * 1_000_000; // our clock
        for i in 0..10u64 {
            let pts = host(i * 10);
            st.note_received(pts, local(i * 10 + 3), 1000, true);
            st.note_decoded(pts, local(i * 10 + 5));
            st.note_decode_us(2000, false);
            st.note_moonlight_decode_us(1500);
            st.note_displayed(pts, local(i * 10 + 5), local(i * 10 + 6), local(i * 10 + 9));
            st.note_moonlight_render(local(i * 10 + 4), local(i * 10 + 5), local(i * 10 + 6));
            st.note_host_timing(&crate::quic::HostTiming {
                pts_ns: pts,
                host_us: 1000,
                stages: Some(crate::quic::HostStages {
                    queue_us: 200,
                    encode_us: 500,
                    pace_us: 100,
                }),
                // The host stamps a repeated picture 0.
                ready_us: Some(if i == 9 { 0 } else { 800 }),
            });
        }
        let s = st.drain_at(
            &Counters {
                frames_dropped: 2,
                fec_recovered: 5,
                rtt_us: 900,
                target_kbps: 20_000,
                ..Counters::default()
            },
            t0 + Duration::from_millis(1000),
        );
        assert_eq!(s.received, 10);
        assert_eq!((s.decoded, s.presented), (Some(10), Some(10)));
        assert_eq!(s.host_net.p50_us, 3000);
        let ml = &s.moonlight;
        assert_eq!(
            (ml.host.p50_us, ml.host.n, s.host.n),
            (800, 9, 10),
            "a repeat stays out"
        );
        assert_eq!(
            (ml.decode.p50_us, ml.queue.p50_us, ml.render.p50_us),
            (1500, 1000, 1000)
        );
        assert_eq!(s.e2e_decoded.p50_us, 5000);
        assert_eq!(s.e2e.p50_us, 9000);
        assert_eq!(
            (s.display.p50_us, s.pace.p50_us, s.latch.p50_us),
            (4000, 1000, 3000)
        );
        assert_eq!((s.host.p50_us, s.net.p50_us), (1000, 2000));
        assert_eq!(s.host_xfer.p50_us, 200);
        assert_eq!(s.decode.p50_us, 2000);
        assert_eq!((s.lost, s.fec, s.rtt_us), (2, 5, Some(900)));
        assert!(!s.same_host_clock);
        assert_eq!(s.skew_trimmed, 0);
        assert_eq!(s.bytes, 10_000);

        // Counters are windowed, samples reset, stickiness survives.
        let s2 = st.drain(&Counters {
            frames_dropped: 3,
            fec_recovered: 5,
            ..Counters::default()
        });
        assert_eq!((s2.lost, s2.fec, s2.received), (1, 0, 0));
        assert_eq!(
            (s2.decoded, s2.presented, s2.skipped),
            (Some(0), Some(0), None)
        );
        assert!(!s2.e2e.is_measured() && !s2.moonlight.host.is_measured());
    }

    /// A gauge is set when its reader has news, not once a window: it holds until the next set.
    #[test]
    fn a_set_gauge_holds_across_windows() {
        let st = stats(0);
        let battery = Some(Battery {
            percent: 40,
            charging: false,
        });
        let load = HostLoad {
            gpu_pct: Some(90),
            cpu_pct: None,
        };
        st.set_battery(battery);
        st.set_host_load(load);
        for _ in 0..2 {
            let s = st.drain(&Counters::default());
            assert_eq!((s.battery, s.host_load), (battery, load));
        }
        st.set_battery(None);
        st.set_host_load(HostLoad::default());
        let s = st.drain(&Counters::default());
        assert_eq!((s.battery, s.host_load), (None, HostLoad::default()));
    }

    /// The audio offset and the microphone read 0 both before they start and while they rest.
    /// What was measured once stays a figure of the session.
    #[test]
    fn an_offset_and_a_microphone_stay_measured_at_zero() {
        let st = stats(0);
        let known = |av_offset_ms, mic_sent| {
            let s = st.drain(&Counters {
                av_offset_ms,
                mic_sent,
                ..Counters::default()
            });
            ((s.av_measured, s.av_offset_ms), (s.mic_used, s.mic_sent))
        };
        assert_eq!(known(0, 0), ((false, 0), (false, 0)));
        assert_eq!(known(-3, 50), ((true, -3), (true, 50)));
        assert_eq!(known(0, 50), ((true, 0), (true, 0)));
    }

    #[test]
    fn slices_count_one_frame_and_a_late_timing_still_matches() {
        let st = stats(0);
        st.note_received(100 * S, 0, 500, false);
        st.note_received(100 * S, 100 * S + 2_000_000, 700, true);
        let s = st.drain(&Counters::default());
        assert_eq!((s.received, s.bytes, s.host_net.p50_us), (1, 1200, 2000));
        assert!(s.same_host_clock);
        // The 0xCF for that frame lands after the window closed: still matched.
        st.note_host_timing(&crate::quic::HostTiming {
            pts_ns: 100 * S,
            host_us: 1500,
            stages: None,
            ready_us: None,
        });
        let s = st.drain(&Counters::default());
        assert_eq!((s.host.p50_us, s.net.p50_us), (1500, 500));
        assert!(!s.host_queue.is_measured() && !s.moonlight.host.is_measured());
    }

    #[test]
    fn impossible_samples_are_counted_not_kept() {
        let st = stats(-10 * S as i64);
        st.note_received(100 * S, 100 * S + 1_000_000, 10, true);
        let s = st.drain(&Counters::default());
        assert_eq!((s.skew_trimmed, s.host_net.n), (1, 0));
    }

    #[test]
    fn a_disabled_window_notes_nothing_and_reopens_clean() {
        let st = stats(0);
        let c = Counters {
            frames_dropped: 50,
            ..Counters::default()
        };
        st.set_enabled(false, &c);
        st.note_received(100 * S, 100 * S + 1_000_000, 10, true);
        st.note_skipped(3, 1);
        assert_eq!(st.drain(&c).received, 0);
        st.set_enabled(true, &c);
        st.note_skipped(3, 1);
        let s = st.drain(&Counters {
            frames_dropped: 52,
            ..Counters::default()
        });
        assert_eq!((s.lost, s.skipped, s.skipped_overflow), (2, Some(4), 1));
    }

    /// A picture at the host's mode reads as the mode alone; one the host scaled down leads
    /// with its own size and names the mode after it. Compact names no size.
    #[test]
    fn the_mode_line_names_the_host_size_beside_a_smaller_picture() {
        let mut s = StatsSnapshot {
            width: 3840,
            height: 2160,
            refresh_hz: 60,
            ..Default::default()
        };
        let first = |s: &StatsSnapshot, tier, advanced| format(s, tier, advanced)[0].text.clone();
        let plain = first(&s, StatsVerbosity::Normal, false);
        assert!(plain.starts_with("3840×2160@60"), "{plain}");
        let compact = first(&s, StatsVerbosity::Compact, false);
        s.picture = Some((3840, 2160));
        assert_eq!(first(&s, StatsVerbosity::Normal, false), plain);
        s.picture = Some((3840, 2176));
        assert_eq!(
            first(&s, StatsVerbosity::Normal, false),
            plain,
            "padded output"
        );
        s.picture = Some((1920, 1080));
        for advanced in [false, true] {
            let scaled = format(&s, StatsVerbosity::Detailed, advanced);
            assert_eq!(
                scaled[0].fields[..2],
                ["1920×1080@60", "host renders 3840×2160"],
                "advanced={advanced}"
            );
        }
        assert_eq!(first(&s, StatsVerbosity::Compact, false), compact);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn snapshots_round_trip_as_json() {
        let mut s = desktop();
        s.extras.push(Extra::detail("present: mailbox"));
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<StatsSnapshot>(&json).unwrap(), s);
        s.screen = Some("HDMI-A-1".into());
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<StatsSnapshot>(&json).unwrap(), s);
        s.role = Some(crate::quic::v2::hello::Role::Second);
        s.role_reason = Some(crate::quic::v2::hello::RoleReason::MonitorsHeld);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""role":"second","role_reason":"monitors_held""#));
        assert_eq!(serde_json::from_str::<StatsSnapshot>(&json).unwrap(), s);
        // A reader older than a field still parses a newer writer's line.
        let partial: StatsSnapshot = serde_json::from_str(r#"{"received":5,"future":1}"#).unwrap();
        assert_eq!((partial.received, partial.screen), (5, None));
        assert_eq!((partial.role, partial.role_reason), (None, None));
    }

    /// A mirrored session names its monitor on the first line of every full tier; a session on
    /// its own screen, and a compact overlay, say nothing of it.
    #[test]
    fn a_mirrored_session_names_its_screen() {
        let mut s = desktop();
        for advanced in [false, true] {
            for tier in [StatsVerbosity::Normal, StatsVerbosity::Detailed] {
                assert!(!all(&s, tier, advanced).contains("Screen"), "{tier:?}");
            }
        }
        s.screen = Some("HDMI-A-1".into());
        for advanced in [false, true] {
            for tier in [StatsVerbosity::Normal, StatsVerbosity::Detailed] {
                let head = &format(&s, tier, advanced)[0];
                assert!(
                    head.fields.contains(&"Screen HDMI-A-1".to_string()),
                    "{tier:?}"
                );
            }
            assert!(!all(&s, StatsVerbosity::Compact, advanced).contains("Screen"));
        }
        // On its own screen the role is named, the only screen staying silent.
        s.screen = None;
        s.role = Some(crate::quic::v2::hello::Role::Second);
        let head = &format(&s, StatsVerbosity::Normal, false)[0];
        assert!(head.fields.contains(&"Second screen".to_string()));
        s.role = Some(crate::quic::v2::hello::Role::Only);
        assert!(!all(&s, StatsVerbosity::Normal, false).contains("screen"));
    }

    /// Slot 0 is Player 1, and the line leads the overlay so a co-op guest reads it
    /// first. Silent with no pad or a lone player 1, which is most sessions.
    #[test]
    fn the_player_line_names_every_slot_this_session_holds() {
        assert_eq!(player_label(0), None);
        assert_eq!(player_label(0b1), None);
        assert_eq!(player_label(0b11).as_deref(), Some("players 1 · 2"));
        assert_eq!(player_label(0b10).as_deref(), Some("player 2"));
        assert_eq!(player_label(0b1010).as_deref(), Some("players 2 · 4"));

        let mut s = StatsSnapshot {
            window_ms: 1000,
            received: 60,
            ..StatsSnapshot::default()
        };
        assert!(!format(&s, StatsVerbosity::Compact, false)[0]
            .text
            .starts_with("player"));
        s.pad_slots = 0b10;
        for advanced in [true, false] {
            for tier in [
                StatsVerbosity::Compact,
                StatsVerbosity::Normal,
                StatsVerbosity::Detailed,
            ] {
                assert_eq!(format(&s, tier, advanced)[0].text, "player 2");
            }
        }
        assert!(format(&s, StatsVerbosity::Off, false).is_empty());
    }

    /// The line names the link and why: the ports when they decided it, a measurement on
    /// Wi-Fi, the wake shape and a small buffer when they apply.
    #[test]
    fn the_link_line_says_what_paces_and_why() {
        use crate::abr::LinkSource::*;
        use crate::abr::Shape::{Auto, Wake};
        use crate::transport::{IFACE_KIND_ETHERNET as ETH, IFACE_KIND_WIFI as WIFI};
        let f = |kind, mbps| crate::quic::LinkFacts { kind, mbps };
        assert_eq!(
            link_line(f(ETH, 2_500), f(ETH, 1_000), (1_000_000, Ports), Auto, None),
            "Link 1 Gbit/s \u{2014} host 2.5 GbE, this device 1 GbE"
        );
        assert_eq!(
            link_line(f(ETH, 1_000), f(ETH, 0), (940_000, Measured), Auto, None),
            "Link 940 Mbit/s, measured"
        );
        assert_eq!(
            link_line(
                f(ETH, 1_000),
                f(WIFI, 866),
                (180_000, Measured),
                Wake,
                Some(208)
            ),
            "Link 180 Mbit/s, Wi-Fi, measured \u{00b7} paced because this device loses the start \
             of frames \u{00b7} receive buffer 208 KB \u{2014} raise net.core.rmem_max"
        );
        assert_eq!(
            link_line(f(0, 0), f(0, 0), (800_000, Floor), Auto, None),
            "Link 800 Mbit/s, not measured yet"
        );
        assert_eq!(
            link_line(f(ETH, 1_000), f(ETH, 100), (800_000, Floor), Auto, None),
            "Link 100 Mbit/s, not measured yet"
        );
    }

    /// One window: lost frames, FEC-repaired shards, the RFI gauge, round trip in ms.
    fn window(lost: u32, fec: u32, rfis_last_min: u32, rtt_ms: u32) -> StatsSnapshot {
        StatsSnapshot {
            lost,
            fec,
            rfis_last_min,
            rtt_us: (rtt_ms > 0).then_some(rtt_ms * 1000),
            ..StatsSnapshot::default()
        }
    }

    #[test]
    fn quality_shows_the_worst_of_the_last_three_windows() {
        use Quality::*;
        let clean = window(0, 0, 0, 5);
        let cases: &[(&str, &[StatsSnapshot], Quality)] = &[
            ("no window yet", &[], Starting),
            ("clean", &[window(0, 0, 0, 5)], Good),
            ("a lost frame", &[window(1, 0, 0, 5)], Poor),
            ("a recovery ask", &[window(0, 0, 1, 5)], Poor),
            (
                "the gauge falling is no ask",
                &[
                    window(0, 0, 3, 5),
                    window(0, 0, 2, 5),
                    window(0, 0, 2, 5),
                    window(0, 0, 1, 5),
                ],
                Good,
            ),
            ("fec only", &[window(0, 4, 0, 5)], Fair),
            ("rtt over the fair line", &[window(0, 0, 0, 61)], Fair),
            ("rtt over the poor line", &[window(0, 0, 0, 151)], Poor),
            ("unknown rtt", &[window(0, 0, 0, 0)], Good),
            (
                "poor holds for three windows",
                &[window(1, 0, 0, 5), clean.clone(), clean.clone()],
                Poor,
            ),
            (
                "then clears",
                &[
                    window(1, 0, 0, 5),
                    clean.clone(),
                    clean.clone(),
                    clean.clone(),
                ],
                Good,
            ),
            (
                "fair under poor",
                &[window(1, 0, 0, 5), window(0, 4, 0, 5), clean.clone()],
                Poor,
            ),
        ];
        for (name, windows, want) in cases {
            let mut state = QualityState::default();
            let mut shown = state.shown();
            for w in *windows {
                shown = quality(w, &mut state);
            }
            assert_eq!(shown, *want, "{name}");
            assert_eq!(state.shown(), shown, "{name}");
        }
    }
}

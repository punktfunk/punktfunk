//! The media pipeline's vocabulary: what a decode backend must offer, and what a stage above it
//! is allowed to assume.
//!
//! Each console decodes video in one or two lanes and plays audio on one or two routes, all in
//! its own platform crates. Those crates implement these traits; `session` is written against
//! them rather than against any one lane.
//!
//! **The traits describe capability, not policy.** A sink says what it can take
//! ([`VideoSinkCaps`]) and does it; anchoring, freeze-until-reanchor, backlog metering and
//! concealment are the stages' business, above this seam and identical on every backend.
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use anyhow::Result;
use punktfunk_core::quic;
use punktfunk_core::reanchor::DecoderClass;

/// Feed refused: the decoder is still opening. Distinct from a decode error.
#[derive(Debug)]
pub struct NotReady;

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("decode pipeline not loaded yet — holding")
    }
}

impl std::error::Error for NotReady {}

/// Video backend capabilities. Every `false` disables a stage behaviour; avoids per-backend
/// matches scattered across the pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoSinkCaps {
    /// Feed carries a presentation timestamp.
    pub pts: bool,
    /// Slice-progressive delivery. Requires repeatable PTS, implies [`Self::pts`].
    pub partial_au: bool,
    /// Decoder has a droppable render queue.
    pub flush: bool,
    /// Every frame decodes on its own (PyroWave): loss never needs a re-anchor.
    pub intra_only: bool,
    /// Decoder holds each frame until its stamp; others present on arrival whatever the stamp.
    pub holds_pts: bool,
    /// The decoder paces its pictures against its own audio plane ([`VideoSink::audio_plane`]).
    /// Smoothness then needs the plane, and the stage lines pictures up on a slot grid for it
    /// (`session::timeline`). Otherwise Smoothness is a count of frames the sink's own present
    /// queue holds.
    pub plane_paced: bool,
    /// How the decoder treats an AU that names a picture it does not hold. After a loss the
    /// stage admits AUs by it (`reanchor::AuAdmission`).
    pub decoder_class: DecoderClass,
    /// An intra-refresh wave heals this decoder. The code that opens the decoder tells the host
    /// (`NativeClient::set_wave_heals`); on `false` the host answers a loss it cannot anchor with
    /// a keyframe.
    pub wave_heals: bool,
}

impl VideoSinkCaps {
    /// Narrowest backend: bare feed.
    pub const FEED_ONLY: Self = Self {
        pts: false,
        partial_au: false,
        flush: false,
        intra_only: false,
        holds_pts: false,
        plane_paced: false,
        decoder_class: DecoderClass::Strict,
        wave_heals: false,
    };
}

/// Per-delivery facts a decoder may need beside the bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeedFlags {
    /// The AU's chunks start on shard boundaries (`USER_FLAG_CHUNK_ALIGNED`).
    pub chunk_aligned: bool,
    /// Every shard of the AU arrived.
    pub complete: bool,
    /// The host's capture PTS, unmapped: the overlay's per-picture key.
    pub host_pts_ns: u64,
}

/// Monotonic clock for presentation pacing. A decoder's is unrelated to host capture or wall-clock;
/// mapping is `session::timeline`'s job.
pub trait MediaClock: Send + Sync {
    /// Nanoseconds since the decoder loaded.
    fn now_ns(&self) -> u64;
}

/// One loaded video decoder.
pub trait VideoSink: Send {
    fn name(&self) -> &'static str;

    fn caps(&self) -> VideoSinkCaps;

    /// Feed one AU (or one piece). PTS is in this sink's clock; ignored if caps deny timestamps.
    fn feed(&self, au: &[u8], pts_ns: u64, flags: FeedFlags) -> Result<()>;

    /// Drop the render queue. No-op where [`VideoSinkCaps::flush`] is false.
    fn flush(&self) -> Result<()> {
        Ok(())
    }

    /// Queued frames, or `None` if backend can't report. `None` ≠ empty; stages treat differently.
    fn queue_depth(&self) -> Option<u32> {
        None
    }

    /// Negotiated colorimetry, plus HDR mastering metadata where the session applies it.
    fn set_color(&self, _meta: Option<&quic::HdrMeta>, _color: quic::ColorInfo) -> Result<()> {
        Ok(())
    }

    fn clock(&self) -> Option<&dyn MediaClock> {
        None
    }

    /// Audio plane for this load (also an [`AudioSink`]; route needs nothing else).
    fn audio_plane(&self) -> Option<Arc<dyn AudioPlane>> {
        None
    }

    /// How long the decoder itself took over the last fed picture, where the sink can tell it
    /// from the rest of [`feed`](Self::feed) (copies, waits on the presenter). `None` = the
    /// whole feed is the decode.
    fn decode_us(&self) -> Option<u32> {
        None
    }

    /// `true` once when the decoder needs a keyframe soon with nothing lost. The pump asks the
    /// host for it.
    fn keyframe_due(&self) -> bool {
        false
    }

    /// Decoder failed unrecoverably (no re-anchor works). Ends session if true.
    fn is_dead(&self) -> bool {
        false
    }
}

/// Audio format a sink declares. Stage produces exactly this; no conversion after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    /// Opus the sink decodes itself: the wire's stereo as-is, or 5.1 re-encoded into the sink's
    /// own layout.
    Opus { channels: u8 },
    /// Interleaved f32 in punktfunk's channel order (libopus output). No conversion needed.
    PcmF32 { channels: u8, sample_rate: u32 },
}

impl AudioFormat {
    /// Channels to speaker. Never folded (route is pre-negotiated to match). Mismatch is a bug.
    pub fn channels(self) -> u8 {
        match self {
            Self::Opus { channels } | Self::PcmF32 { channels, .. } => channels,
        }
    }
}

/// One packet on its way to a sink, in whatever shape that sink declared.
pub enum Samples<'a> {
    Opus(&'a [u8]),
    F32(&'a [f32]),
}

/// Somewhere a session's audio can go: a console's output port, a decoder's audio plane, or a
/// test's recorder. `session::audio`'s stage is written against this, not against any of them.
pub trait AudioSink: Send + Sync {
    fn name(&self) -> &'static str;

    fn format(&self) -> AudioFormat;

    /// Feed packet stamped in host capture clock. Timeline sinks map it; others ignore it.
    fn feed(&self, samples: Samples<'_>, host_pts_ns: u64) -> Result<()>;

    /// Concealment for a quiet wire: played like fed audio, but no packet carried it, so it is
    /// neither counted as one nor placed against the picture. A sink that conceals by itself
    /// keeps this default, which plays nothing.
    fn conceal(&self, _samples: Samples<'_>) -> Result<()> {
        Ok(())
    }

    /// The packets about to be fed are for audio already concealed: the wire was late, not
    /// lossy. A sink that steers its depth runs deeper for it.
    fn late_packets(&self) {}

    /// Queue depth in ms, or `None` if sink can't report.
    fn depth_ms(&self) -> Option<i64> {
        None
    }

    /// Number of output grains that had to be padded because the queue ran short.
    fn underruns(&self) -> Option<u64> {
        None
    }
}

/// A decoder's own audio plane, loaded with its video.
///
/// A decoder that paces the picture only while its plane exists and is primed depends on it.
/// The plane needs no continuous feeding after the prime.
pub trait AudioPlane: AudioSink {
    /// Lead of plane stamps over its clock (ms). Negative means plane is starved; on software
    /// route this is normal, not a fault.
    fn lead_ms(&self) -> i64;

    /// Run plane's thread until `stop`. Carry load prime until load confirms; keep checks off the
    /// feed path. Blocks; caller provides thread. `route` labels the log line.
    fn run_keepalive(&self, stop: &AtomicBool, route: &'static str);

    /// Hold extra queue depth (ms) to pace picture against presentation cushion. Raise only:
    /// monotonic stamps can't give depth back once taken. No-op if plane has no lead to move.
    fn set_extra_lead_ms(&self, _ms: i64) {}

    /// Whether real audio may ride this plane (vs. keepalive only).
    ///
    /// Plane may exist unproven: backend accepts but confirms later or never. Feeding costs nothing
    /// if it fails, but routing real audio to an unproven plane silences the session. Conservative
    /// verdict: separate questions.
    fn accepts_stream(&self) -> bool {
        true
    }
}

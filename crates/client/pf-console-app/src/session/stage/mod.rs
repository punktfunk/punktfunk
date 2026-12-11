//! The video stage: what reaches the decoder between "an access unit arrived" and "the decoder
//! has been fed", on any backend.
//!
//! The pump hands each delivery over as a [`WireFrame`]. Slice-progressive reassembly sits in
//! [`parts`] and the feed's cost in [`timing`], each on its own so it stays testable.

pub mod parts;
pub mod recovery;
pub mod timing;

/// One delivery off the transport, as the pump sees it — the stage decides what it means.
pub struct WireFrame<'a> {
    pub data: &'a [u8],
    /// Host capture-clock PTS.
    pub pts_ns: u64,
    pub index: u32,
    /// Slice-progressive piece info, `None` for a whole-AU delivery
    /// (`punktfunk_core::session::FramePart`).
    pub part: Option<punktfunk_core::session::FramePart>,
    /// This frame can restart decoding on its own (IDR, or an LTR recovery anchor).
    pub reanchor: bool,
    /// Loss was detected at or before this frame — a sequence gap, or a frame the transport
    /// dropped.
    pub loss: bool,
    pub feed: crate::core::media::FeedFlags,
}

/// What the stage worked out about one delivery before feeding it.
#[derive(Clone, Copy)]
pub struct FrameFlags {
    pub reanchor: bool,
    pub loss: bool,
    /// Host frame index, for logs only.
    pub index: u64,
    /// One piece of a slice-progressive AU; decoder takes it but can't present. Reference points
    /// hang off the piece that completes the AU. `false` on whole-AU path.
    pub partial: bool,
}

/// Outcome of one delivery.
pub enum SinkResult {
    /// Fed to the decoder. `decode_us` is the latency figure for the host's ABR
    /// controller, present only when the sink was built with `report_decode_latency`.
    Presented { decode_us: Option<u32> },
    /// Nothing reached the decoder — frozen, or the play was refused — and no keyframe request
    /// is due yet.
    Held,
    /// Skipped or failed, and the throttle allows asking the host for a keyframe now.
    NeedKeyframe,
    /// The decoder is gone and no frame will present again on it — see
    /// [`crate::core::media::VideoSink::is_dead`]. The pump ends the session on this rather than
    /// re-anchoring, which is the response to lost FRAMES and does nothing for a lost PIPELINE.
    Dead,
}

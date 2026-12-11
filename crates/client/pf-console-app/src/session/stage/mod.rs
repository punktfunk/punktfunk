//! The video stage: what reaches the decoder between "an access unit arrived" and "the decoder
//! has been fed", on any backend.
//!
//! The pump hands each delivery over as a [`WireFrame`], with the gap core reported for it. Which
//! AUs the decoder takes after a loss is [`recovery`]'s; slice-progressive reassembly sits in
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
    /// The frame's wire flags: `FLAG_SOF` and the host's recovery marks.
    pub flags: u32,
    /// Frames lost ahead of this one, 0 for none (`NativeClient::recovery_on_au`).
    pub gap: u32,
    pub feed: crate::core::media::FeedFlags,
}

/// What the stage worked out about one delivery before feeding it.
#[derive(Clone, Copy)]
pub struct FrameFlags {
    pub wire: u32,
    /// AUs lost ahead of this one: on the link, or to a decoder left on a truncated AU.
    pub gap: u32,
    /// Not a later piece of a sliced AU. The loss rule decides here; later pieces follow.
    pub head: bool,
    pub index: u32,
    /// One piece of a slice-progressive AU; decoder takes it but can't present. Reference points
    /// hang off the piece that completes the AU. `false` on whole-AU path.
    pub partial: bool,
}

/// Outcome of one delivery.
pub enum SinkResult {
    /// Fed to the decoder. `decode_us` is the latency figure for the host's ABR
    /// controller, present only when the sink was built with `report_decode_latency`.
    Presented { decode_us: Option<u32> },
    /// Nothing reached the decoder: the AU is withheld after a loss, or belongs to one that is.
    Held,
    /// Nothing reached the decoder, and only a keyframe restarts it. Core spaces the asks.
    NeedKeyframe,
    /// The decoder is gone and no frame will present again on it — see
    /// [`crate::core::media::VideoSink::is_dead`]. The pump ends the session on this rather than
    /// re-anchoring, which is the response to lost FRAMES and does nothing for a lost PIPELINE.
    Dead,
}

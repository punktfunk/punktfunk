//! The video stage: what reaches the decoder between "an access unit arrived" and "the decoder
//! has been fed", on any backend.
//!
//! The pump hands each delivery over as a [`WireFrame`]. Slice-progressive reassembly sits in
//! [`parts`] and the feed's cost in [`timing`], each on its own so it stays testable.

pub mod parts;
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

//! [`StreamConfig`]: what one capture stream decides before its loop thread exists, resolved
//! once by `spawn_pipewire`. The thread adds only what it asks at run time — the producer's
//! probe, the GPU's modifier lists, the identity's ladder at offer time — so the offer it
//! builds is a function of data.

use super::plan::NegotiationPlan;
use super::CaptureOpts;
use crate::ZeroCopyPolicy;
use pf_zerocopy::{Ladder, Refusal};

/// The stream's decisions. No field is read again from the environment or a shared cell.
pub(super) struct StreamConfig {
    /// The producer's PipeWire node.
    pub(super) node_id: u32,
    /// The open's options, `want_hdr` already dropped under `PUNKTFUNK_FORCE_SHM`. Its `knobs`
    /// are the open's.
    pub(super) opts: CaptureOpts,
    /// Seeds negotiation and sizes a Mutter virtual monitor; `(w, h, hz)`.
    pub(super) preferred: Option<(u32, u32, u32)>,
    /// Encode-backend facts from the facade.
    pub(super) policy: ZeroCopyPolicy,
    /// The zero-copy negotiation.
    pub(super) plan: NegotiationPlan,
    /// [`crate::VirtualOutputOpts::gives_way`].
    pub(super) gives_way: bool,
}

impl StreamConfig {
    /// The offer carries 10-bit formats: PQ, or the producer's own 10-bit SDR.
    pub(super) fn ten_bit(&self) -> bool {
        self.opts.want_hdr || self.opts.sdr10_native
    }

    /// Tiled 10-bit goes out for NVENC's raw convert, which reads it; such a frame is held,
    /// never imported.
    pub(super) fn hdr_tiled_raw(&self, ladder: &Ladder) -> bool {
        self.ten_bit()
            && self.policy.gamescope_tiled
            && self.plan.nvenc_raw
            && !ladder.refused(Refusal::HdrTiled)
    }

    /// The CPU arm takes 10-bit frames in shared memory. Only gamescope fills it with 10 bits,
    /// and its dmabufs are device memory, which a discrete GPU does not let the CPU map.
    pub(super) fn ten_bit_shm(&self, want_dmabuf: bool) -> bool {
        self.ten_bit() && self.opts.producer_is_gamescope && !want_dmabuf
    }

    /// Explicit sync needs a dmabuf lane, or a 10-bit dmabuf offer the CPU arm maps, and a DRM
    /// node that serves syncobjs; whether a buffer then carries sync points is the producer's
    /// call.
    pub(super) fn wants_sync(&self, want_dmabuf: bool) -> bool {
        let mapped_ten_bit = self.ten_bit() && !self.ten_bit_shm(want_dmabuf);
        self.opts.knobs.explicit_sync && (mapped_ten_bit || want_dmabuf)
    }
}

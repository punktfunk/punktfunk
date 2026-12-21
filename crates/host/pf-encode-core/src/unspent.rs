//! How much rate budget an AMD encoder's firmware may be carrying unspent since its last
//! initialization. A VCN before generation 4 adds what a frame leaves of its budget to a signed
//! 32-bit count of bits, and once that count passes 2³¹ every frame comes out too small until
//! the encoder is initialized again. A UVD 6 encoder, the Polaris family, breaks near a fifth
//! of that. A keyframe does not clear the count.
//!
//! Under CBR a calm picture leaves almost its whole budget. Under a VBR mode the firmware
//! carries a twentieth of the budget, whatever the picture. A backend keeps an [`Unspent`] per
//! initialization and re-initializes when it is [`Unspent::due`]: AMF on Windows, VAAPI and
//! Vulkan Video on Linux. Pure, so its tests run wherever this crate builds.

/// Half a VCN 1–3 firmware's 2³¹-bit limit: the other half covers a firmware that carries
/// faster than the one measured.
pub const DUE_BITS: u64 = 1 << 30;

/// A UVD 6 encoder breaks near 2³¹ / 5 bits (UVD 6.3, firmware 0x01821000, Mesa 26.3).
/// 2²⁷ is under a third of that, and the count measured to hold on that card.
pub const UVD_6_DUE_BITS: u64 = 1 << 27;

/// The count for one initialization of the encoder.
#[derive(Clone, Copy, Debug)]
pub struct Unspent {
    bits: u64,
    due_bits: u64,
    cbr: bool,
}

impl Unspent {
    /// `cbr` says the encoder runs CBR, not a VBR mode. Due at [`DUE_BITS`].
    pub fn new(cbr: bool) -> Self {
        Self::with_due_bits(cbr, DUE_BITS)
    }

    /// [`Self::new`], due at `due_bits`.
    pub fn with_due_bits(cbr: bool, due_bits: u64) -> Self {
        debug_assert!(due_bits > 0, "unspent reopen threshold must be non-zero");
        Self {
            bits: 0,
            due_bits,
            cbr,
        }
    }

    /// One frame came out: `budget_bits` is the target rate over the frame rate, `spent_bits`
    /// the frame's size.
    pub fn note(&mut self, budget_bits: u64, spent_bits: u64) {
        let vbr = budget_bits / 20;
        self.bits += match self.cbr {
            true => budget_bits.saturating_sub(spent_bits).max(vbr),
            false => vbr,
        };
    }

    /// The encoder was initialized again.
    pub fn restart(&mut self) {
        self.bits = 0;
    }

    /// The bits counted so far.
    pub fn bits(&self) -> u64 {
        self.bits
    }

    /// The count at which this one is due.
    pub fn due_bits(&self) -> u64 {
        self.due_bits
    }

    /// The encoder should be initialized again before its next frame.
    pub fn due(&self) -> bool {
        self.bits >= self.due_bits
    }
}

#[cfg(test)]
mod tests {
    use super::{Unspent, DUE_BITS, UVD_6_DUE_BITS};

    /// Seconds of 60 fps frames of `spent_bits` until the count is due at `bps`.
    fn seconds_until_due(cbr: bool, bps: u64, spent_bits: u64) -> u64 {
        let mut unspent = Unspent::new(cbr);
        let mut frames = 0;
        while !unspent.due() {
            unspent.note(bps / 60, spent_bits);
            frames += 1;
        }
        frames / 60
    }

    /// The encoder's targets for sessions of 20, 40 and 150 Mbit/s, and a calm 4 KB frame.
    #[test]
    fn the_count_is_due_at_half_the_measured_limit() {
        const CALM: u64 = 32_000;
        for (bps, vbr_s, cbr_s) in [
            (17_986_000, 1194, 66),
            (36_205_000, 593, 31),
            (136_412_000, 157, 8),
        ] {
            assert_eq!(seconds_until_due(false, bps, CALM), vbr_s, "VBR at {bps}");
            assert_eq!(seconds_until_due(true, bps, CALM), cbr_s, "CBR at {bps}");
        }
    }

    /// A busy picture spends its budget, and CBR still counts the VBR share.
    #[test]
    fn a_busy_cbr_picture_counts_as_vbr() {
        let bps = 17_986_000;
        assert_eq!(seconds_until_due(true, bps, bps / 60 * 2), 1194);
    }

    #[test]
    fn a_uvd_6_count_is_due_at_its_own_threshold_and_keeps_it_over_a_restart() {
        const { assert!(UVD_6_DUE_BITS < DUE_BITS / 4) };
        let mut unspent = Unspent::with_due_bits(true, UVD_6_DUE_BITS);
        unspent.note(UVD_6_DUE_BITS - 1, 0);
        assert!(!unspent.due());
        unspent.note(1, 0);
        assert!(unspent.due());
        unspent.restart();
        assert_eq!((unspent.bits(), unspent.due_bits()), (0, UVD_6_DUE_BITS));
        assert!(!unspent.due());
    }
}

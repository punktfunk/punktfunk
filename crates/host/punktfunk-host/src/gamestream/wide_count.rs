//! HEVC for a GameStream client, recoded with a 16-bit picture order count.
//!
//! A decoder that missed pictures derives the count of the next one from the last it decoded,
//! which is right only within half the count's range. A repair frame behind a longer gap then
//! names a reference the decoder does not hold, and the picture stays broken until a keyframe.
//! AMF codes 4 bits, so 8 missed pictures are enough. 16 bits outlast every loss a repair
//! frame answers. Only parameter sets and slice headers change: the decode is bit-exact.
//!
//! Each keyframe that carries an SPS decides from it; 8 bits or more go out as they came. A
//! unit that does not recode ends the recode for the session. The client then holds an SPS the
//! stream no longer matches, so that unit also owes it a keyframe.

use std::borrow::Cow;

use pf_bitstream::h265::poc_widen::{poc_lsb_bits, PocWidener};

/// A count narrower than this is recoded. Half of 2^8 is 128 pictures, a second at 120 Hz.
const NARROW_BELOW: u32 = 8;

/// One session's recode state.
#[derive(Default)]
pub(super) struct WideCount {
    /// `Some` from a keyframe with a narrow count on.
    widener: Option<PocWidener>,
    /// A unit did not recode: every later one goes out as it came.
    gave_up: bool,
}

impl WideCount {
    /// Recode `au` in place when the stream's count is narrow. `true`: a keyframe is owed.
    pub(super) fn apply(&mut self, au: &mut Vec<u8>, keyframe: bool) -> bool {
        if self.gave_up {
            return false;
        }
        let own_sps = keyframe.then(|| poc_lsb_bits(au)).flatten();
        if let Some(bits) = own_sps {
            self.widener = (bits < NARROW_BELOW).then(PocWidener::new);
        }
        let Some(widener) = &mut self.widener else {
            return false;
        };
        match widener.recode(au) {
            Some(Cow::Owned(wide)) => *au = wide,
            Some(Cow::Borrowed(_)) => {}
            None => {
                self.widener = None;
                self.gave_up = true;
                tracing::warn!("video: HEVC unit not recoded to a 16-bit picture count");
                // A unit with its own SPS replaces the wide one at the client by itself.
                return own_sps.is_none();
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use pf_bitstream::testing::{split_h265_aus, H265_BEAR, H265_POC4};

    use super::*;

    /// Each access unit of `stream` as the session sends it, the first one a keyframe, and
    /// whether any owed a keyframe.
    fn sent(count: &mut WideCount, stream: &[u8]) -> (Vec<Vec<u8>>, bool) {
        let mut owed = false;
        let out = split_h265_aus(stream)
            .iter()
            .enumerate()
            .map(|(i, au)| {
                let mut au = au.to_vec();
                owed |= count.apply(&mut au, i == 0);
                au
            })
            .collect();
        (out, owed)
    }

    #[test]
    fn a_4_bit_count_goes_out_in_16_bits() {
        let (out, owed) = sent(&mut WideCount::default(), H265_POC4);
        assert_eq!(poc_lsb_bits(&out[0]), Some(16));
        let came = split_h265_aus(H265_POC4);
        assert!(out.iter().zip(&came).all(|(sent, came)| sent != came));
        assert!(!owed);
    }

    #[test]
    fn a_count_of_8_bits_goes_out_byte_for_byte() {
        assert_eq!(poc_lsb_bits(H265_BEAR), Some(8));
        let (out, owed) = sent(&mut WideCount::default(), H265_BEAR);
        assert_eq!(out.concat(), H265_BEAR);
        assert!(!owed);
    }

    #[test]
    fn a_unit_that_does_not_recode_ends_the_recode_and_owes_a_keyframe() {
        let came = split_h265_aus(H265_POC4);
        let mut count = WideCount::default();
        let mut idr = came[0].to_vec();
        assert!(!count.apply(&mut idr, true));
        // A NAL header cut short behind the picture.
        let mut cut = [came[1], &[0, 0, 0, 1, 2]].concat();
        let as_it_came = cut.clone();
        assert!(
            count.apply(&mut cut, false),
            "the client holds the wide SPS"
        );
        assert_eq!(cut, as_it_came);
        // The keyframe that follows carries the stream's own SPS, and stays as it is.
        let (out, owed) = sent(&mut count, H265_POC4);
        assert_eq!(out.concat(), H265_POC4);
        assert!(!owed);
    }
}

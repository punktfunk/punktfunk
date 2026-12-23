//! The NAL units of an H.264 or HEVC access unit: its VPS/SPS/PPS run and its slices. Media
//! Foundation caches the first IDR's run and prepends it to a later IDR an MFT emits without one.

use crate::Codec;

/// H.264 SPS/PPS or HEVC VPS/SPS/PPS.
fn is_parameter_set(codec: Codec, nal: u8) -> bool {
    match codec {
        Codec::H264 => matches!(nal, 7 | 8),
        Codec::H265 | Codec::Av1 | Codec::PyroWave => matches!(nal, 32..=34),
    }
}

/// How many slice NAL units an Annex-B access unit holds. 0 for AV1 and PyroWave, which have none.
pub fn slice_count(codec: Codec, au: &[u8]) -> u32 {
    let is_slice = |header: u8| match codec {
        Codec::H264 => matches!(header & 0x1f, 1 | 5),
        Codec::H265 => (header >> 1) & 0x3f < 32,
        Codec::Av1 | Codec::PyroWave => false,
    };
    let (mut slices, mut i) = (0, 2);
    while i + 1 < au.len() {
        // `i` is where a start code's 1 would be: a byte above 1 is no part of one, so the
        // next candidate is three on.
        match au[i] {
            1 if au[i - 2..i] == [0, 0] => {
                slices += u32::from(is_slice(au[i + 1]));
                i += 3;
            }
            0 => i += 1,
            _ => i += 3,
        }
    }
    slices
}

/// The AU's VPS/SPS/PPS run, or `None` when it carries none. An access-unit delimiter or
/// SEI ahead of the run is skipped rather than treated as its absence — that is the shape
/// Qualcomm's MFT emits, and it publishes the sequence header late and HEVC in-band only,
/// so an IDR without one is undecodable unless we prepend the cached run ourselves.
pub fn parameter_set_prefix(codec: Codec, au: &[u8]) -> Option<&[u8]> {
    let mut run: Option<usize> = None;
    let mut i = 2;
    while i + 1 < au.len() {
        if au[i - 2..i + 1] != [0, 0, 1] {
            i += 1;
            continue;
        }
        // `i` indexes the start code's last byte; the 4-byte form owns the zero before it.
        let header = i + 1;
        let code_start = if i >= 3 && au[i - 3] == 0 {
            i - 3
        } else {
            i - 2
        };
        let nal = match codec {
            Codec::H264 => au[header] & 0x1f,
            Codec::H265 | Codec::Av1 | Codec::PyroWave => (au[header] >> 1) & 0x3f,
        };
        match (is_parameter_set(codec, nal), run) {
            (true, None) => run = Some(code_start),
            (false, Some(start)) => return Some(&au[start..code_start]),
            _ => {}
        }
        i = header + 1;
    }
    run.map(|start| &au[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_classification_matches_the_two_codecs() {
        assert!(is_parameter_set(Codec::H264, 8));
        assert!(!is_parameter_set(Codec::H264, 5));
        assert!(is_parameter_set(Codec::H265, 34));
        assert!(!is_parameter_set(Codec::H265, 19));
    }

    /// Slices count, whatever their start code's length; parameter sets, SEI and delimiters do
    /// not. The start code may sit at any offset, so the scan's stride must not step over one.
    #[test]
    fn slice_count_counts_only_slices() {
        // SPS, PPS, SEI, IDR slice, IDR slice behind a 3-byte start code.
        let h264 = [
            0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB, 0, 0, 0, 1, 0x06, 5, //
            0, 0, 0, 1, 0x65, 0xCC, 0, 0, 1, 0x65, 0xDD,
        ];
        assert_eq!(slice_count(Codec::H264, &h264), 2);
        // AUD, VPS, IDR_W_RADL, TRAIL_R.
        let hevc = [
            0, 0, 0, 1, 0x46, 1, 0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x26, 1, 0, 0, 1, 0x02, 1,
        ];
        assert_eq!(slice_count(Codec::H265, &hevc), 2);
        assert_eq!(slice_count(Codec::Av1, &hevc), 0);
        for pad in 0..7 {
            for fill in [0, 1, 0xFF] {
                let mut au = vec![0, 0, 1, 0x41];
                au.extend(vec![fill; pad]);
                au.extend([0, 0, 1, 0x41]);
                assert_eq!(slice_count(Codec::H264, &au), 2, "{pad} bytes of {fill}");
            }
        }
        // A start code with no byte after it opens nothing.
        assert_eq!(slice_count(Codec::H264, &[0, 0, 1]), 0);
        assert_eq!(slice_count(Codec::H264, &[]), 0);
    }

    /// The cached prefix must end exactly at the first slice NAL, start-code included.
    #[test]
    fn parameter_set_prefix_cuts_at_the_first_slice() {
        // SPS (0x67) + PPS (0x68) + IDR slice (0x65).
        let au = [
            0, 0, 0, 1, 0x67, 0xAA, //
            0, 0, 0, 1, 0x68, 0xBB, //
            0, 0, 0, 1, 0x65, 0xCC,
        ];
        let prefix = parameter_set_prefix(Codec::H264, &au).expect("SPS-led AU has a prefix");
        assert_eq!(prefix, &au[..12]);
        // An AU that opens with the slice has no prefix to cache.
        assert!(parameter_set_prefix(Codec::H264, &au[12..]).is_none());
        // Parameter sets with no slice after them are all prefix.
        assert_eq!(
            parameter_set_prefix(Codec::H264, &au[..12]).expect("all parameter sets"),
            &au[..12]
        );
    }

    /// An MFT that opens the AU with a delimiter still gets its header cached: the
    /// Qualcomm shape.
    #[test]
    fn parameter_set_prefix_skips_a_leading_delimiter() {
        // AUD (0x09) + SPS (0x67) + PPS (0x68) + IDR slice (0x65).
        let au = [
            0, 0, 0, 1, 0x09, 0x10, //
            0, 0, 0, 1, 0x67, 0xAA, //
            0, 0, 0, 1, 0x68, 0xBB, //
            0, 0, 0, 1, 0x65, 0xCC,
        ];
        let prefix =
            parameter_set_prefix(Codec::H264, &au).expect("delimiter-led AU still has a prefix");
        assert_eq!(prefix, &au[6..18]);
        // Delimiter-led, parameter sets running to the end of the AU.
        assert_eq!(
            parameter_set_prefix(Codec::H264, &au[..18]).expect("delimiter then parameter sets"),
            &au[6..18]
        );
    }
}

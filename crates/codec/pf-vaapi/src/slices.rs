//! How a picture's rows are cut into the slices a client asks for, within what the
//! driver takes. Rows are macroblock rows for H.264 and CTU rows for HEVC.

use crate::enc_h265::VA_ATTRIB_NOT_SUPPORTED;

pub const VA_CONFIG_ATTRIB_ENC_MAX_SLICES: u32 = 14;
pub const VA_CONFIG_ATTRIB_ENC_SLICE_STRUCTURE: u32 = 15;

/// `VAConfigAttribEncSliceStructure` bits.
pub const VA_ENC_SLICE_STRUCTURE_POWER_OF_TWO_ROWS: u32 = 0x01;
pub const VA_ENC_SLICE_STRUCTURE_ARBITRARY_MACROBLOCKS: u32 = 0x02;
/// One row per slice.
pub const VA_ENC_SLICE_STRUCTURE_EQUAL_ROWS: u32 = 0x04;
pub const VA_ENC_SLICE_STRUCTURE_ARBITRARY_ROWS: u32 = 0x10;
/// Every slice the same number of rows, the last one as many or fewer.
pub const VA_ENC_SLICE_STRUCTURE_EQUAL_MULTI_ROWS: u32 = 0x20;

/// One slice of a picture, in macroblocks or CTUs in raster order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliceSpan {
    pub first: u32,
    pub count: u32,
}

/// Cut a `width`×`rows` grid of macroblocks or CTUs into at most `asked` slices of whole rows.
/// `max_slices` and `structure` are the driver's two attribute words; a driver that reports
/// either as unsupported gets one slice.
///
/// Slices differ by at most one row where the driver takes any row count. radeonsi reports
/// arbitrary macroblocks beside equal rows, but before VCN 4 it replaces an uneven cut with its
/// own, which splits rows. The equal cut wins there, and 68 rows asked for 16 slices make 14.
pub fn cut_slices(
    width: u32,
    rows: u32,
    asked: u32,
    max_slices: u32,
    structure: u32,
) -> Vec<SliceSpan> {
    let max = if max_slices == VA_ATTRIB_NOT_SUPPORTED {
        1
    } else {
        max_slices
    };
    let n = asked.min(max).min(rows).max(1);
    let takes = |bit: u32| structure & bit != 0;
    let even = takes(VA_ENC_SLICE_STRUCTURE_ARBITRARY_ROWS)
        || takes(VA_ENC_SLICE_STRUCTURE_ARBITRARY_MACROBLOCKS)
            && !takes(VA_ENC_SLICE_STRUCTURE_EQUAL_MULTI_ROWS);
    let start = |k: u32| k * rows / n * width;
    if n == 1 || even {
        return (0..n)
            .map(|k| SliceSpan {
                first: start(k),
                count: start(k + 1) - start(k),
            })
            .collect();
    }
    let equal = rows.div_ceil(n);
    let height = if takes(VA_ENC_SLICE_STRUCTURE_EQUAL_MULTI_ROWS) {
        equal
    } else if takes(VA_ENC_SLICE_STRUCTURE_POWER_OF_TWO_ROWS) {
        equal.next_power_of_two()
    } else if takes(VA_ENC_SLICE_STRUCTURE_EQUAL_ROWS) && equal == 1 {
        1
    } else {
        rows
    };
    (0..rows)
        .step_by(height as usize)
        .map(|row| SliceSpan {
            first: row * width,
            count: height.min(rows - row) * width,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words a Rocket Lake's low-power entrypoint reports for H.264, and radeonsi's.
    const INTEL_LP: u32 = 0x3c;
    const RADEONSI: u32 = 0x26;

    /// The rows of each slice, after checking that they cover the picture without a gap.
    fn heights(rows: u32, asked: u32, max: u32, structure: u32) -> Vec<u32> {
        let width = 120;
        let cut = cut_slices(width, rows, asked, max, structure);
        let mut next = 0;
        for span in &cut {
            assert_eq!(span.first, next, "slices follow each other");
            assert!(span.count > 0 && span.count % width == 0, "whole rows");
            next += span.count;
        }
        assert_eq!(next, rows * width, "the slices cover the picture");
        cut.iter().map(|s| s.count / width).collect()
    }

    #[test]
    fn one_slice_is_the_whole_picture() {
        for structure in [0, INTEL_LP, RADEONSI, VA_ATTRIB_NOT_SUPPORTED] {
            for asked in [0, 1] {
                assert_eq!(heights(68, asked, 256, structure), [68]);
            }
        }
    }

    #[test]
    fn a_driver_that_takes_any_rows_cuts_exactly_what_is_asked() {
        assert_eq!(heights(68, 8, 256, INTEL_LP), [8, 9, 8, 9, 8, 9, 8, 9]);
        assert_eq!(heights(17, 16, 70, INTEL_LP).len(), 16);
        assert_eq!(
            heights(17, 32, 70, INTEL_LP),
            [1; 17],
            "never past the rows"
        );
        assert_eq!(
            heights(135, 32, 256, 0x02).len(),
            32,
            "iHD's full entrypoint"
        );
        for rows in 1..=300 {
            for asked in 1..=32 {
                let cut = heights(rows, asked, 600, INTEL_LP);
                assert_eq!(cut.len() as u32, asked.min(rows));
                assert!(cut.iter().max().unwrap() - cut.iter().min().unwrap() <= 1);
            }
        }
    }

    #[test]
    fn an_equal_rows_driver_gets_equal_slices_and_a_short_last_one() {
        assert_eq!(heights(68, 8, 128, RADEONSI), [9, 9, 9, 9, 9, 9, 9, 5]);
        assert_eq!(heights(68, 16, 128, RADEONSI).len(), 14);
        assert_eq!(heights(34, 8, 128, RADEONSI), [5, 5, 5, 5, 5, 5, 4]);
        for rows in 1..=300 {
            for asked in 1..=32 {
                let cut = heights(rows, asked, 128, RADEONSI);
                let (last, body) = cut.split_last().unwrap();
                assert!(cut.len() as u32 <= asked);
                assert!(body.iter().all(|h| h == &cut[0]) && last <= &cut[0]);
            }
        }
    }

    #[test]
    fn a_narrower_driver_cuts_the_most_it_can() {
        assert_eq!(heights(68, 8, 4, INTEL_LP), [17; 4], "its own maximum");
        let power = VA_ENC_SLICE_STRUCTURE_POWER_OF_TWO_ROWS;
        assert_eq!(heights(68, 8, 256, power), [16, 16, 16, 16, 4]);
        let single_rows = VA_ENC_SLICE_STRUCTURE_EQUAL_ROWS;
        assert_eq!(heights(68, 8, 256, single_rows), [68]);
        assert_eq!(heights(17, 32, 256, single_rows), [1; 17]);
        assert_eq!(heights(68, 8, 256, VA_ATTRIB_NOT_SUPPORTED), [68]);
        assert_eq!(heights(68, 8, VA_ATTRIB_NOT_SUPPORTED, INTEL_LP), [68]);
    }
}

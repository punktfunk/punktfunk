//! The level a Vulkan Video stream states, at Main tier: the smallest whose limits hold its size
//! and frame rate and, for HEVC, its reference pictures. A decoder may size its pool from the
//! level or refuse a level above its own.

use ash::vk::native as hh;

/// What a stream asks of its level.
#[derive(Clone, Copy)]
pub(super) struct Stream {
    /// The coded size.
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: u32,
}

impl Stream {
    fn luma(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// `picture` is HEVC's `MaxLumaPs` or AV1's `MaxPicSize`, `rate` is `MaxLumaSr` or
    /// `MaxDisplayRate`.
    fn fits(self, picture: u64, rate: u64) -> bool {
        self.luma() <= picture && self.luma() * u64::from(self.fps) <= rate
    }
}

/// The HEVC level (Tables A.8 and A.9), 4.0 to 6.0. `pictures` is the size of the reference
/// pool. No level holds 8 pictures of an 8K stream, so that stream takes the smallest level that
/// holds the rest. The bitrate is no part of the choice: decoders do not enforce the level's
/// limit on it, and a higher level is one that fewer of them accept. A stream past 6.0's frame
/// rate states 6.0 for the same reason.
///
/// `driver_max` bounds the answer. RADV passes amdgpu's own number through, which is 0 or 186,
/// so a value that names no level bounds nothing.
pub(super) fn h265(s: Stream, pictures: u32, driver_max: u32) -> hh::StdVideoH265LevelIdc {
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_0 as L4_0;
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1 as L4_1;
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_0 as L5_0;
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1 as L5_1;
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2 as L5_2;
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_0 as L6_0;
    const LEVELS: [(u32, u64, u64); 6] = [
        (L4_0, 2_228_224, 66_846_720),
        (L4_1, 2_228_224, 133_693_440),
        (L5_0, 8_912_896, 267_386_880),
        (L5_1, 8_912_896, 534_773_760),
        (L5_2, 8_912_896, 1_069_547_520),
        (L6_0, 35_651_584, 1_069_547_520),
    ];
    // `MaxDpbSize` (A.4.2): how many pictures of this size the level's pool holds.
    let pool = |max: u64| match s.luma() {
        n if n <= max / 4 => 16,
        n if n <= max / 2 => 12,
        n if n <= max / 4 * 3 => 8,
        _ => 6,
    };
    // No side is longer than the square root of eight times `MaxLumaPs`.
    let side = u64::from(s.width.max(s.height));
    let fits = |l: &&(u32, u64, u64)| s.fits(l.1, l.2) && side * side <= 8 * l.1;
    let level = LEVELS
        .iter()
        .find(|l| fits(l) && pictures <= pool(l.1))
        .or_else(|| LEVELS.iter().find(fits))
        .map_or(L6_0, |l| l.0);
    match driver_max {
        1..=L6_0 => level.min(driver_max),
        _ => level,
    }
}

/// The AV1 `seq_level_idx` (Annex A.3) that also holds `bitrate`, no higher than `driver_max`.
/// The bitrate is the one the session opens at; the header is not written again for a later one.
/// Every level holds the format's eight reference frames, so the pool does not count here.
pub(super) fn av1(
    s: Stream,
    bitrate: u64,
    driver_max: hh::StdVideoAV1Level,
) -> hh::StdVideoAV1Level {
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_4_0 as L4_0;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_4_1 as L4_1;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_5_0 as L5_0;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_5_1 as L5_1;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_5_2 as L5_2;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_6_0 as L6_0;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_6_1 as L6_1;
    use hh::StdVideoAV1Level_STD_VIDEO_AV1_LEVEL_6_2 as L6_2;
    const LEVELS: [(u32, u64, u64, u64); 8] = [
        (L4_0, 2_359_296, 70_778_880, 12),
        (L4_1, 2_359_296, 141_557_760, 20),
        (L5_0, 8_912_896, 267_386_880, 30),
        (L5_1, 8_912_896, 534_773_760, 40),
        (L5_2, 8_912_896, 1_069_547_520, 60),
        (L6_0, 35_651_584, 1_069_547_520, 60),
        (L6_1, 35_651_584, 2_139_095_040, 100),
        (L6_2, 35_651_584, 4_278_190_080, 160),
    ];
    // `MaxHSize` and `MaxVSize`.
    let sides = |level| match level {
        L4_0 | L4_1 => (6144, 3456),
        L5_0 | L5_1 | L5_2 => (8192, 4352),
        _ => (16384, 8704),
    };
    LEVELS
        .iter()
        .find(|l| {
            let (w, h) = sides(l.0);
            s.fits(l.1, l.2) && bitrate <= l.3 * 1_000_000 && s.width <= w && s.height <= h
        })
        .map_or(driver_max, |l| l.0.min(driver_max))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(width: u32, height: u32, fps: u32) -> Stream {
        Stream { width, height, fps }
    }

    fn av1_at(s: Stream, mbps: u64, driver_max: u32) -> u32 {
        av1(s, mbps * 1_000_000, driver_max)
    }

    /// Level numbers as `general_level_idc / 3`, the way the specification writes them.
    fn h265_at(s: Stream, driver_max: u32) -> u32 {
        const NAMES: [u32; 13] = [10, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62];
        NAMES[h265(s, 8, driver_max) as usize]
    }

    /// Eight reference pictures set the level at 1080p and at 4K, the frame rate above.
    #[test]
    fn an_hevc_stream_states_the_level_it_needs() {
        let rows = [
            ((1280, 720, 60), 40),
            ((1920, 1088, 60), 50),
            ((2560, 1440, 60), 50),
            ((2560, 1440, 120), 51),
            ((3456, 1440, 100), 51),
            ((3840, 2160, 60), 60),
            ((3840, 2160, 120), 60),
            // 8K holds six pictures at every level.
            ((7680, 4320, 30), 60),
            // Past the frame rate of 6.0.
            ((3840, 2160, 240), 60),
            ((7680, 4320, 60), 60),
            ((8192, 4352, 240), 60),
        ];
        for ((w, h, fps), want) in rows {
            let got = h265_at(stream(w, h, fps), 0);
            assert_eq!(got, want, "{w}x{h}@{fps}");
        }
    }

    /// The driver's maximum bounds the level, unless it names none.
    #[test]
    fn the_driver_bounds_the_stated_level() {
        let four_k = stream(3840, 2160, 60);
        assert_eq!(h265_at(four_k, 8), 51, "5.1");
        assert_eq!(h265_at(four_k, 0), 60, "unstated");
        assert_eq!(h265_at(four_k, 186), 60, "amdgpu's number");
        assert_eq!(av1_at(four_k, 80, 16), 16);
        assert_eq!(av1_at(stream(16384, 8704, 240), 80, 16), 16);
    }

    #[test]
    fn an_av1_stream_states_the_level_it_needs() {
        let rows = [
            ((1280, 720, 60, 10), 8),
            ((1920, 1088, 60, 20), 9),
            ((1920, 1088, 120, 20), 12),
            ((2560, 1440, 120, 40), 13),
            ((3840, 2160, 60, 40), 13),
            ((3840, 2160, 120, 60), 14),
            ((3840, 2160, 60, 90), 17),
            ((7680, 4320, 60, 100), 17),
            // A wide picture passes `MaxHSize` before `MaxPicSize`.
            ((6400, 320, 30, 10), 12),
        ];
        for ((w, h, fps, mbps), want) in rows {
            let got = av1_at(stream(w, h, fps), mbps, 23);
            assert_eq!(got, want, "{w}x{h}@{fps} at {mbps} Mbit/s");
        }
    }
}

//! The level a Vulkan Video stream states, at Main tier: the smallest whose limits hold its size
//! and frame rate and, for H.264 and HEVC, its reference pictures. A decoder may size its pool
//! from the level or refuse a level above its own.

use super::DPB_SLOTS;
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
    /// `picture` is AV1's `MaxPicSize`, `rate` its `MaxDisplayRate`.
    fn fits(self, picture: u64, rate: u64) -> bool {
        let luma = u64::from(self.width) * u64::from(self.height);
        luma <= picture && luma * u64::from(self.fps) <= rate
    }
}

/// The `level_idc` each [`hh::StdVideoH264LevelIdc`] names.
pub(super) const H264_LEVEL_IDC: [u8; 19] = [
    10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
];

/// The H.264 level [`pf_vaapi::enc_params::h264_level`] picks, as the VAAPI encoder states it for
/// the same session, and how many reference slots its pool holds. Recovery needs four: the
/// reference, the picture being coded and the two a late loss anchors on.
///
/// `driver_max` bounds the level, and the slots follow. A driver that leaves it 0, or gives a
/// value that names no level, bounds nothing.
pub(super) fn h264(s: Stream, driver_max: u32) -> (hh::StdVideoH264LevelIdc, u32) {
    let highest = H264_LEVEL_IDC
        .get(driver_max as usize)
        .filter(|_| driver_max > 0)
        .unwrap_or(&62);
    let (level, slots) = pf_vaapi::enc_params::h264_level(s.width, s.height, s.fps, 1, *highest);
    let level = H264_LEVEL_IDC.iter().position(|&idc| idc == level as u8);
    (
        level.expect("the table names every level") as u32,
        u32::from(slots).clamp(4, DPB_SLOTS),
    )
}

/// The HEVC level [`pf_vaapi::enc_params::hevc_level`] picks for a pool of `pictures`, as the
/// VAAPI encoder states it for the same session.
///
/// `driver_max` bounds the answer. RADV passes amdgpu's own number through, which is 0 or 186,
/// so a value that names no level bounds nothing.
pub(super) fn h265(s: Stream, pictures: u32, driver_max: u32) -> hh::StdVideoH265LevelIdc {
    use hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_0 as L6_0;
    let level = match pf_vaapi::enc_params::hevc_level(s.width, s.height, s.fps, 1, pictures).0 {
        120 => hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_0,
        123 => hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_4_1,
        150 => hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_0,
        153 => hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1,
        156 => hh::StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_2,
        _ => L6_0,
    };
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
    use pf_vaapi::enc_params::SessionParams;

    fn stream(width: u32, height: u32, fps: u32) -> Stream {
        Stream { width, height, fps }
    }

    /// The same stream as the VAAPI encoder describes it.
    fn vaapi(s: Stream) -> SessionParams {
        SessionParams {
            width: s.width,
            height: s.height,
            fps_num: s.fps,
            fps_den: 1,
            bitrate_bps: 20_000_000,
            slots: 8,
            max_num_reorder_frames: 0,
            initial_qp: 26,
            vbv_frames: 1.0,
            full_range: false,
            slices: 1,
        }
    }

    /// The H.264 level as the specification writes it, and the slots.
    fn h264_at(s: Stream, driver_max: u32) -> (u8, u32) {
        let (level, slots) = h264(s, driver_max);
        (H264_LEVEL_IDC[level as usize], slots)
    }

    /// The picture size and the frame rate set the level, and the level the slots. The VAAPI
    /// encoder states the same level and keeps as many for the same stream.
    #[test]
    fn an_h264_stream_states_the_level_it_needs() {
        let rows = [
            ((1280, 720, 60), (41, 8)),
            ((1280, 800, 60), (41, 7)),
            ((1920, 1088, 60), (50, 8)),
            ((1920, 1088, 120), (51, 8)),
            ((1920, 1088, 240), (52, 8)),
            ((2560, 1440, 60), (51, 8)),
            ((2560, 1440, 120), (52, 8)),
            ((3440, 1440, 100), (52, 8)),
            ((3840, 2160, 30), (51, 4)),
            ((3840, 2160, 60), (52, 4)),
            ((3840, 2160, 120), (60, 8)),
            // Past the frame rate of 6.2.
            ((4096, 4096, 480), (62, 8)),
        ];
        for ((w, h, fps), want) in rows {
            let s = stream(w, h, fps);
            assert_eq!(h264_at(s, 0), want, "{w}x{h}@{fps}");
            let vaapi = vaapi(s);
            let same = (vaapi.h264_level() as u8, vaapi.h264_max_slots().into());
            assert_eq!(same, want, "VAAPI at {w}x{h}@{fps}");
        }
    }

    fn av1_at(s: Stream, mbps: u64, driver_max: u32) -> u32 {
        av1(s, mbps * 1_000_000, driver_max)
    }

    /// Level numbers as `general_level_idc / 3`, the way the specification writes them.
    fn h265_at(s: Stream, driver_max: u32) -> u32 {
        const NAMES: [u32; 13] = [10, 20, 21, 30, 31, 40, 41, 50, 51, 52, 60, 61, 62];
        NAMES[h265(s, DPB_SLOTS, driver_max) as usize]
    }

    /// Eight reference pictures set the level at 1080p and at 4K, the frame rate above. The
    /// VAAPI encoder states the same level for the same stream.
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
            let vaapi = vaapi(stream(w, h, fps)).hevc_level_idc();
            assert_eq!(u32::from(vaapi) / 3, want, "VAAPI");
        }
    }

    /// The driver's maximum bounds the level, unless it names none.
    #[test]
    fn the_driver_bounds_the_stated_level() {
        let four_k = stream(3840, 2160, 60);
        let fast = stream(3840, 2160, 120);
        assert_eq!(h264_at(fast, 15), (52, 4), "5.2, with its pool");
        assert_eq!(h264_at(fast, 0), (60, 8), "unstated");
        assert_eq!(h264_at(fast, 186), (60, 8), "no level's number");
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

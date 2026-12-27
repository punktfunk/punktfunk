//! What the SoC decodes, from `/sys/class/amstream/vcodec_profile`.

use pf_video_codec::Codec;

/// The codecs this SoC decodes, and what each one takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub h264: Option<Limits>,
    pub hevc: Option<Limits>,
    pub av1: Option<Limits>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Pictures past 1920×1088.
    pub uhd: bool,
    pub ten_bit: bool,
}

impl Caps {
    pub fn get(&self, codec: Codec) -> Option<Limits> {
        match codec {
            Codec::H264 => self.h264,
            Codec::H265 => self.hevc,
            Codec::Av1 => self.av1,
            Codec::PyroWave => None,
        }
    }
}

/// Reads the profile's `name:feature, feature;` lines. The kernel appends `_unsupport` to the
/// name of a codec the chip lacks and `_fb` to one with a two-stage decoder. Some codecs are
/// listed twice; the lines agree.
pub fn parse_profile(text: &str) -> Caps {
    let mut caps = Caps::default();
    for line in text.lines() {
        let Some((name, features)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.ends_with("_unsupport") {
            continue;
        }
        let has = |f: &str| features.split([',', ';']).any(|t| t.trim() == f);
        let limits = Some(Limits {
            uhd: has("4k") || has("8k"),
            ten_bit: has("10bit"),
        });
        match name.trim_end_matches("_fb") {
            "mh264" => caps.h264 = limits,
            "hevc" => caps.hevc = limits,
            "av1" => caps.av1 = limits,
            _ => {}
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An S922X on CoreELEC 22, shortened.
    const S922X: &str = "vdec_common:vdec;\n\
        h264mvc:;\n\
        mh264:4k, dwrite, compressed, frame_dv, fence, multi_frame_dv;\n\
        hevc_fb:4k, 8bit, 10bit, dwrite, compressed, frame_dv, fence;\n\
        h266_unsupport:;\n\
        av1_unsupport:;\n\
        vp9_fb:4k, 10bit, dwrite, compressed, fence;\n";

    #[test]
    fn an_s922x_decodes_h264_and_ten_bit_hevc_but_no_av1() {
        let caps = parse_profile(S922X);
        let h264 = Limits {
            uhd: true,
            ten_bit: false,
        };
        let hevc = Limits {
            uhd: true,
            ten_bit: true,
        };
        assert_eq!(caps.get(Codec::H264), Some(h264));
        assert_eq!(caps.get(Codec::H265), Some(hevc));
        assert_eq!(caps.get(Codec::Av1), None);
    }

    #[test]
    fn an_av1_line_reads_with_and_without_the_two_stage_suffix() {
        for line in ["av1:4k, 10bit;", "av1_fb:8k, 10bit;"] {
            let av1 = parse_profile(line).av1.expect(line);
            assert!(av1.uhd && av1.ten_bit, "{line}");
        }
    }

    #[test]
    fn an_empty_profile_decodes_nothing() {
        assert_eq!(parse_profile(""), Caps::default());
        assert_eq!(parse_profile("garbage"), Caps::default());
    }
}

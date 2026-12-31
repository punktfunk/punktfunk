//! The minimum QP (quantizer) of a hardware encoder. A lower QP keeps more detail and costs
//! more bits, so a limit stops an encoder with rate to spare from coding detail that is hard to
//! see. It is part of an Automatic rate that the host decides. The session carries a [`MinQp`], and
//! the encoder that opened asks it for its number.

use crate::Codec;

/// What a session asks of its encoder. The wire carries it as one byte ([`Self::to_wire`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinQp {
    #[default]
    Off,
    /// The number `AUTO` has for the encoder and the picture.
    Auto,
    /// A tester's number for H.264 and HEVC. AV1 has another scale and keeps [`Self::Auto`].
    At(u8),
}

/// The programming interface an encoder is driven through, as far as Auto tells them apart.
/// VAAPI is left out: on AMD it runs CBR, where small frames make an older card restart the
/// encoder, every few seconds at a high bitrate ([`crate::unspent`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderApi {
    Nvenc,
    Vulkan,
    Amf,
    Qsv,
    MediaFoundation,
    VideoToolbox,
}

pub(crate) const NVIDIA: u32 = 0x10DE;
const AMD: u32 = 0x1002;
const APPLE: u32 = 0x106B;

/// What Auto picks, per interface, PCI vendor and codec: in 8-bit, in 10-bit SDR and in HDR (PQ).
/// 0 is none. Any other encoder runs without a limit: nobody has looked at one there.
///
/// - 8-bit: games hide the steps of a dark gradient under faint noise. At the number for 10-bit
///   SDR the encoder drops that noise and the steps show. AMF stops near NVENC's numbers by
///   itself. Nobody has looked at such a gradient on Vulkan Video or VideoToolbox.
/// - HDR: a step of the PQ scale is a larger step in brightness, so the same QP looks coarser.
/// - H.264 is always 8-bit. It has no row on a Mac, where VideoToolbox holds it at a higher QP.
/// - HEVC on a Mac loses clearly more than on NVENC at the same QP. Its numbers match the loss.
/// - AV1's numbers are on its own scale to 255, and match the loss of HEVC. Nobody has looked at
///   it in 8-bit.
const AUTO: &[(EncoderApi, u32, Codec, [u8; 3])] = &[
    (EncoderApi::Nvenc, NVIDIA, Codec::H264, [7, 0, 0]),
    (EncoderApi::Nvenc, NVIDIA, Codec::H265, [5, 14, 8]),
    (EncoderApi::Nvenc, NVIDIA, Codec::Av1, [0, 26, 14]),
    (EncoderApi::Vulkan, AMD, Codec::H265, [0, 14, 8]),
    (EncoderApi::Amf, AMD, Codec::H265, [0, 14, 8]),
    (EncoderApi::VideoToolbox, APPLE, Codec::H265, [0, 10, 6]),
];

/// The top of the H.264 and HEVC scale.
const MAX: u8 = 51;

impl MinQp {
    const WIRE_AUTO: u8 = 255;

    /// `PUNKTFUNK_MIN_QP`'s value: `off`, or a number on the H.264 and HEVC scale. Unset and
    /// anything else is [`Self::Auto`].
    pub fn from_env(value: Option<&str>) -> Self {
        let value = value.map_or("", str::trim);
        match value.parse() {
            Ok(0) => MinQp::Off,
            Ok(qp @ 1..=MAX) => MinQp::At(qp),
            _ if value.eq_ignore_ascii_case("off") => MinQp::Off,
            _ => MinQp::Auto,
        }
    }

    /// `EncodeKnobs::min_qp`'s byte: 0 is off, 255 is Auto, any other is the number.
    pub fn to_wire(self) -> u8 {
        match self {
            MinQp::Off => 0,
            MinQp::Auto => Self::WIRE_AUTO,
            MinQp::At(qp) => qp,
        }
    }

    /// A number above the scale is no limit: clamped, it would ruin the picture.
    pub fn from_wire(byte: u8) -> Self {
        match byte {
            Self::WIRE_AUTO => MinQp::Auto,
            1..=MAX => MinQp::At(byte),
            _ => MinQp::Off,
        }
    }

    /// The limit for one encoder at the depth it codes, on its codec's own scale. 0 is none.
    /// `hdr` is true for a PQ picture. A 10-bit picture can be SDR.
    pub fn limit(
        self,
        api: EncoderApi,
        vendor_id: u32,
        codec: Codec,
        bit_depth: u8,
        hdr: bool,
    ) -> u8 {
        let takes_a_number = match codec {
            Codec::H264 | Codec::H265 => true,
            Codec::Av1 | Codec::PyroWave => false,
        };
        match self {
            MinQp::Off => return 0,
            MinQp::At(qp) if takes_a_number => return qp,
            MinQp::At(_) | MinQp::Auto => {}
        }
        let picture = match (bit_depth >= 10, hdr) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        AUTO.iter()
            .find(|row| (row.0, row.1, row.2) == (api, vendor_id, codec))
            .map_or(0, |row| row.3[picture])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEL: u32 = 0x8086;

    /// Auto limits only the encoders of its table, each at its own number for an 8-bit, a 10-bit
    /// SDR and an HDR picture.
    #[test]
    fn auto_limits_only_the_encoders_of_its_table() {
        use EncoderApi::*;
        for (api, vendor, h264, hevc) in [
            (Nvenc, NVIDIA, 7, [5, 14, 8]),
            (Vulkan, AMD, 0, [0, 14, 8]),
            (Amf, AMD, 0, [0, 14, 8]),
            (VideoToolbox, APPLE, 0, [0, 10, 6]),
            (Vulkan, INTEL, 0, [0; 3]),
            (Vulkan, NVIDIA, 0, [0; 3]),
            (Qsv, INTEL, 0, [0; 3]),
            (MediaFoundation, NVIDIA, 0, [0; 3]),
            (MediaFoundation, AMD, 0, [0; 3]),
        ] {
            let auto = |codec, depth, hdr| MinQp::Auto.limit(api, vendor, codec, depth, hdr);
            let what = format!("{api:?} on {vendor:#x}");
            assert_eq!(auto(Codec::H264, 8, false), h264, "{what}");
            let pictures = [(8, false), (10, false), (10, true)];
            let got = pictures.map(|(depth, hdr)| auto(Codec::H265, depth, hdr));
            assert_eq!(got, hevc, "{what}");
        }
    }

    /// A tester's number holds on every encoder, in SDR and HDR.
    #[test]
    fn a_number_holds_for_h264_and_hevc_everywhere() {
        for (api, vendor) in [
            (EncoderApi::Qsv, INTEL),
            (EncoderApi::Amf, AMD),
            (EncoderApi::Nvenc, NVIDIA),
        ] {
            for (codec, hdr) in [
                (Codec::H264, false),
                (Codec::H265, false),
                (Codec::H265, true),
            ] {
                let limit = |min: MinQp| min.limit(api, vendor, codec, 10, hdr);
                assert_eq!(limit(MinQp::At(18)), 18);
                assert_eq!(limit(MinQp::Off), 0);
            }
        }
    }

    /// AV1 has a limit on NVENC in 10-bit alone, and a number for the other codecs never
    /// becomes its index.
    #[test]
    fn av1_takes_its_own_number_or_none() {
        let nvenc =
            |min: MinQp, depth, hdr| min.limit(EncoderApi::Nvenc, NVIDIA, Codec::Av1, depth, hdr);
        for min in [MinQp::Auto, MinQp::At(18)] {
            assert_eq!([false, true].map(|hdr| nvenc(min, 10, hdr)), [26, 14]);
            assert_eq!(nvenc(min, 8, false), 0);
            for (api, vendor) in [
                (EncoderApi::Vulkan, AMD),
                (EncoderApi::Amf, AMD),
                (EncoderApi::Qsv, INTEL),
            ] {
                assert_eq!(min.limit(api, vendor, Codec::Av1, 10, true), 0);
            }
            let pyrowave = min.limit(EncoderApi::Nvenc, NVIDIA, Codec::PyroWave, 10, true);
            assert_eq!(pyrowave, 0);
        }
        assert_eq!(nvenc(MinQp::Off, 10, true), 0);
    }

    /// The variable and the wire name the same choice. A value that is neither is Auto's.
    #[test]
    fn the_variable_and_the_wire_name_the_same_choice() {
        for (value, want, byte) in [
            (None, MinQp::Auto, 255),
            (Some("52"), MinQp::Auto, 255),
            (Some("fine"), MinQp::Auto, 255),
            (Some("off"), MinQp::Off, 0),
            (Some("OFF"), MinQp::Off, 0),
            (Some("0"), MinQp::Off, 0),
            (Some(" 12 "), MinQp::At(12), 12),
        ] {
            assert_eq!(MinQp::from_env(value), want);
            assert_eq!(want.to_wire(), byte);
            assert_eq!(MinQp::from_wire(byte), want);
        }
        for byte in [52, 200] {
            assert_eq!(MinQp::from_wire(byte), MinQp::Off);
        }
    }
}

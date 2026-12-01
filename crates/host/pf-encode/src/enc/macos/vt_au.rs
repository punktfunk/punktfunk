//! The access unit VideoToolbox hands back, as the host sends it: VideoToolbox writes each NAL
//! unit behind a big-endian length and keeps the parameter sets in the format description; the
//! wire carries Annex-B with the parameter sets in-band on every keyframe.
//!
//! Pure. [`annex_b`] builds on every target. The SPS restatement needs the vendored H.264 parser,
//! a macOS dependency and a dev-dependency elsewhere, so it builds on macOS and in every target's
//! tests.

#[cfg(any(test, target_os = "macos"))]
use anyhow::{anyhow, Context};
use anyhow::{ensure, Result};
#[cfg(any(test, target_os = "macos"))]
use cros_codecs::codec::h264::{
    parser::{Nalu, NaluType, Parser, Sps, VuiParams},
    synthesizer::Synthesizer,
};

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// `nal` as the wire carries it from a session that never reorders frames: an H.264 SPS as
/// [`restate_sps`] restates it, any other unit as it is. An SPS that does not restate passes
/// through unchanged, and the first such failure is logged.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn no_reorder_unit(nal: &[u8]) -> Vec<u8> {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    let restated = restate_sps(nal).unwrap_or_else(|e| {
        LOGGED.call_once(|| {
            tracing::warn!(error = %format!("{e:#}"), "H.264 SPS sent without a reorder bound");
        });
        None
    });
    restated.unwrap_or_else(|| nal.to_vec())
}

/// An H.264 SPS restated to say output order is decode order: VUI `bitstream_restriction` with
/// `max_num_reorder_frames` 0 and `max_dec_frame_buffering` equal to `max_num_ref_frames`. An SPS
/// without a VUI gains one with every other flag clear. With no stated bound a client decoder
/// fills the level's whole DPB, up to 16 pictures, before it shows the first.
///
/// `None` for any other unit, for an SPS that states a bound, and for POC type 2, whose output
/// order is decode order already. The SPS is written anew and kept only when it reads back equal
/// in every field the restriction does not set. Reorder 0 is true only for a stream that never
/// reorders frames.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn restate_sps(nal: &[u8]) -> Result<Option<Vec<u8>>> {
    if nal.first().map(|h| h & 0x1f) != Some(NaluType::Sps as u8) {
        return Ok(None);
    }
    let (ref_idc, sps) = parse_sps(nal)?;
    let vui = &sps.vui_parameters;
    if sps.pic_order_cnt_type == 2
        || (sps.vui_parameters_present_flag && vui.bitstream_restriction_flag)
    {
        return Ok(None);
    }
    // The parser leaves an absent VUI at its default, every flag clear.
    let want = Sps {
        vui_parameters_present_flag: true,
        vui_parameters: VuiParams {
            bitstream_restriction_flag: true,
            // No limit on motion vectors, bytes per picture or bits per macroblock, as
            // `SpsBuilder` states it.
            motion_vectors_over_pic_boundaries_flag: true,
            max_bytes_per_pic_denom: 0,
            max_bits_per_mb_denom: 0,
            log2_max_mv_length_horizontal: 15,
            log2_max_mv_length_vertical: 15,
            max_num_reorder_frames: 0,
            max_dec_frame_buffering: u32::from(sps.max_num_ref_frames),
            ..vui.clone()
        },
        ..*sps
    };
    let mut out = Vec::new();
    Synthesizer::<Sps, _>::synthesize(ref_idc, &want, &mut out, true)
        .map_err(|e| anyhow!("write the SPS: {e}"))?;
    // The synthesizer leads with a start code; the head holds bare units.
    let out = out.split_off(START_CODE.len());
    ensure!(
        *parse_sps(&out)?.1 == want,
        "the restated SPS reads back different"
    );
    Ok(Some(out))
}

/// The SPS a bare unit states, and its `nal_ref_idc`.
#[cfg(any(test, target_os = "macos"))]
fn parse_sps(nal: &[u8]) -> Result<(u8, std::rc::Rc<Sps>)> {
    let unit = [&START_CODE[..], nal].concat();
    let nalu = Nalu::next(&mut std::io::Cursor::new(&unit[..]))
        .map_err(anyhow::Error::msg)
        .context("find the SPS unit")?;
    let sps = Parser::default()
        .parse_sps(&nalu)
        .map_err(anyhow::Error::msg)
        .context("parse the SPS")?
        .clone();
    Ok((nalu.header.ref_idc, sps))
}

/// Annex-B for one access unit: each of `head` (parameter sets, then SEI, as bare NAL units),
/// then each NAL unit of `sample`, whose units sit behind `len_size`-byte lengths.
pub(crate) fn annex_b(head: &[&[u8]], sample: &[u8], len_size: usize) -> Result<Vec<u8>> {
    ensure!(
        (1..=4).contains(&len_size),
        "NAL length field of {len_size} bytes"
    );
    let head_len: usize = head.iter().map(|n| n.len() + START_CODE.len()).sum();
    let mut out = Vec::with_capacity(head_len + sample.len() + 16);
    for nal in head {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    let mut rest = sample;
    while !rest.is_empty() {
        ensure!(rest.len() >= len_size, "NAL length cut short");
        let (len, body) = rest.split_at(len_size);
        let len = len.iter().fold(0usize, |n, &b| n << 8 | usize::from(b));
        ensure!(
            len > 0 && len <= body.len(),
            "NAL of {len} bytes past the sample end"
        );
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(&body[..len]);
        rest = &body[len..];
    }
    ensure!(out.len() > head_len, "sample holds no NAL unit");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_b_table() {
        let sps = [0x67u8, 0xAA];
        let pps = [0x68u8, 0xBB];
        type Row<'a> = (&'a str, Vec<&'a [u8]>, Vec<u8>, usize, Option<Vec<u8>>);
        let rows: Vec<Row> = vec![
            (
                "a keyframe gains its parameter sets ahead of the slice",
                vec![&sps, &pps],
                vec![0, 0, 0, 2, 0x65, 0xCC],
                4,
                Some(vec![
                    0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB, 0, 0, 0, 1, 0x65, 0xCC,
                ]),
            ),
            (
                "two units behind two-byte lengths",
                vec![],
                vec![0, 1, 0x41, 0, 2, 0x06, 0x05],
                2,
                Some(vec![0, 0, 0, 1, 0x41, 0, 0, 0, 1, 0x06, 0x05]),
            ),
            (
                "a length past the end is refused",
                vec![],
                vec![0, 0, 0, 9, 0x41],
                4,
                None,
            ),
            (
                "a zero length is refused",
                vec![],
                vec![0, 0, 0, 0],
                4,
                None,
            ),
            ("a cut length is refused", vec![], vec![0, 0], 4, None),
            (
                "parameter sets alone are no access unit",
                vec![&sps],
                vec![],
                4,
                None,
            ),
            (
                "a length field wider than four bytes is refused",
                vec![],
                vec![0; 6],
                5,
                None,
            ),
        ];
        for (name, head, sample, len_size, want) in rows {
            assert_eq!(annex_b(&head, &sample, len_size).ok(), want, "{name}");
        }
    }
}

#[cfg(test)]
mod sps_tests {
    use super::*;
    use cros_codecs::codec::h264::parser::{Level, Profile, SpsBuilder};

    /// VideoToolbox's H.264 SPS through ffmpeg at 2560x1440: level 5.0, POC type 0, 7
    /// references. Tagged input gets a VUI with colour, untagged input no VUI at all.
    const SPS_VUI: [u8; 16] = [
        0x27, 0x64, 0x00, 0x32, 0xac, 0x56, 0x20, 0x02, 0x80, 0x0b, 0x5a, 0x6a, 0x04, 0x04, 0x02,
        0x04,
    ];
    const SPS_NO_VUI: [u8; 11] = [
        0x27, 0x64, 0x00, 0x32, 0xac, 0x56, 0x20, 0x02, 0x80, 0x0b, 0x59,
    ];

    /// A bare SPS unit, as the synthesizer writes it after its start code.
    fn write(sps: &Sps) -> Vec<u8> {
        let mut out = Vec::new();
        Synthesizer::<Sps, _>::synthesize(3, sps, &mut out, true).unwrap();
        out.split_off(START_CODE.len())
    }

    fn builder(poc_type: u8) -> SpsBuilder {
        SpsBuilder::new()
            .profile_idc(Profile::High)
            .level_idc(Level::L5_1)
            .chroma_format_idc(1)
            .max_num_ref_frames(4)
            .frame_mbs_only_flag(true)
            .direct_8x8_inference_flag(true)
            .pic_order_cnt_type(poc_type)
            .resolution(2560, 1440)
    }

    /// The restated SPS states reorder 0, the references as the DPB, and no limit on motion
    /// vectors, bytes per picture or bits per macroblock; every other parsed field, colour
    /// included, is the original's.
    fn check_restated(name: &str, nal: &[u8], refs: u32) -> Vec<u8> {
        let (_, was) = parse_sps(nal).unwrap();
        let out = restate_sps(nal).unwrap().expect(name);
        let (ref_idc, now) = parse_sps(&out).unwrap();
        assert_eq!(ref_idc, nal[0] >> 5 & 3, "{name}");
        let only_the_restriction = Sps {
            vui_parameters_present_flag: true,
            vui_parameters: VuiParams {
                bitstream_restriction_flag: true,
                motion_vectors_over_pic_boundaries_flag: true,
                max_bytes_per_pic_denom: 0,
                max_bits_per_mb_denom: 0,
                log2_max_mv_length_horizontal: 15,
                log2_max_mv_length_vertical: 15,
                max_num_reorder_frames: 0,
                max_dec_frame_buffering: refs,
                ..was.vui_parameters.clone()
            },
            ..*was
        };
        assert_eq!(*now, only_the_restriction, "{name}");
        assert_eq!(
            restate_sps(&out).unwrap(),
            None,
            "{name}: a stated bound stays"
        );
        out
    }

    #[test]
    fn videotoolbox_sps_with_and_without_a_vui_gains_a_zero_reorder_bound() {
        let (_, tagged) = parse_sps(&SPS_VUI).unwrap();
        let (_, untagged) = parse_sps(&SPS_NO_VUI).unwrap();
        assert!(tagged.vui_parameters.colour_description_present_flag);
        assert!(!untagged.vui_parameters_present_flag);
        // The flag the restatement sets sits in the last byte: every byte before it is kept.
        for (name, nal) in [("VUI", &SPS_VUI[..]), ("no VUI", &SPS_NO_VUI[..])] {
            let out = check_restated(name, nal, 7);
            assert_eq!(out[..nal.len() - 1], nal[..nal.len() - 1], "{name}");
            assert_eq!(
                no_reorder_unit(nal),
                out,
                "{name}: the wire carries the restatement"
            );
        }
    }

    #[test]
    fn emulation_prevention_survives_the_rewrite() {
        // num_units_in_tick 1 is 31 zero bits: the unit needs emulation prevention bytes.
        let nal = write(&builder(0).timing_info(1, 240, true).build());
        assert!(nal.windows(3).any(|w| w == [0, 0, 3]));
        let out = check_restated("timing", &nal, 4);
        assert!(out.windows(3).any(|w| w == [0, 0, 3]));
        assert!(!out.windows(3).any(|w| w[..2] == [0, 0] && w[2] < 3));
    }

    #[test]
    fn other_units_and_garbage_pass_through_untouched() {
        let poc2 = write(&builder(2).build());
        let pps = [0x28, 0xee, 0x3c, 0xb0];
        for (name, nal) in [
            ("POC type 2", &poc2[..]),
            ("a PPS", &pps[..]),
            ("an empty unit", &[][..]),
            ("a cut SPS", &SPS_VUI[..4]),
            ("an SPS of noise", &[0x67, 0xff, 0xff, 0xff][..]),
        ] {
            assert_eq!(no_reorder_unit(nal), nal, "{name}");
        }
        assert_eq!(restate_sps(&poc2).unwrap(), None);
        assert!(restate_sps(&SPS_VUI[..4]).is_err());
    }
}

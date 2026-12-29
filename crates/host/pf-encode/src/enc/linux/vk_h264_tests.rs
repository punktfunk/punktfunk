//! What a client makes of the H.264 headers, without a device: the tests write the Std structs
//! the encoder hands the driver as the syntax puts them, and the clients' own planner
//! (`pf-bitstream`) reads them back.

use super::super::build::{h264_parameter_sets, H264_MAX_FRAME_NUM};
use super::super::record::{h264_numbers, h264_reference_ops};
use super::super::{coded_size, level};
use super::*;
use ash::vk::native as h;
use cros_codecs::codec::h264::nalu_writer::NaluWriter;
use pf_bitstream::h264::{ColourDescription, DisplayCrop, H264Planner};
use std::collections::HashMap;

struct Bits<'a>(NaluWriter<&'a mut Vec<u8>>);

impl Bits<'_> {
    fn u(&mut self, bits: usize, value: u32) {
        self.0.write_f(bits, value).unwrap();
    }

    fn ue(&mut self, value: impl Into<u32>) {
        self.0.write_ue(value.into()).unwrap();
    }
}

/// One NAL unit: what `body` writes, then the stop bit and the padding.
fn nal(ref_idc: u8, kind: u8, body: impl FnOnce(&mut Bits)) -> Vec<u8> {
    let mut out = Vec::new();
    let mut w = Bits(NaluWriter::new(&mut out, true));
    w.0.write_header(ref_idc, kind).unwrap();
    body(&mut w);
    w.u(1, 1);
    while !w.0.aligned() {
        w.u(1, 0);
    }
    drop(w);
    out
}

/// 7.3.2.1.1, E.1.1 and 7.3.2.2, for the fields the encoder leaves zero as well.
fn parameter_set_nals(
    sps: &h::StdVideoH264SequenceParameterSet,
    vui: &h::StdVideoH264SequenceParameterSetVui,
    pps: &h::StdVideoH264PictureParameterSet,
) -> Vec<u8> {
    let mut out = nal(3, 7, |w| {
        w.u(8, sps.profile_idc);
        w.u(8, 0); // constraint_set flags
        w.u(8, level::H264_LEVEL_IDC[sps.level_idc as usize].into());
        w.ue(sps.seq_parameter_set_id);
        w.ue(sps.chroma_format_idc);
        w.ue(sps.bit_depth_luma_minus8);
        w.ue(sps.bit_depth_chroma_minus8);
        w.u(2, 0); // transform bypass, scaling matrix
        w.ue(sps.log2_max_frame_num_minus4);
        w.ue(sps.pic_order_cnt_type);
        w.ue(sps.max_num_ref_frames);
        w.u(1, sps.flags.gaps_in_frame_num_value_allowed_flag());
        w.ue(sps.pic_width_in_mbs_minus1);
        w.ue(sps.pic_height_in_map_units_minus1);
        w.u(1, sps.flags.frame_mbs_only_flag());
        w.u(1, sps.flags.direct_8x8_inference_flag());
        w.u(1, sps.flags.frame_cropping_flag());
        if sps.flags.frame_cropping_flag() == 1 {
            w.ue(sps.frame_crop_left_offset);
            w.ue(sps.frame_crop_right_offset);
            w.ue(sps.frame_crop_top_offset);
            w.ue(sps.frame_crop_bottom_offset);
        }
        w.u(1, sps.flags.vui_parameters_present_flag());
        w.u(2, 0); // aspect ratio, overscan
        w.u(1, vui.flags.video_signal_type_present_flag());
        w.u(3, vui.video_format.into());
        w.u(1, vui.flags.video_full_range_flag());
        w.u(1, vui.flags.color_description_present_flag());
        w.u(8, vui.colour_primaries.into());
        w.u(8, vui.transfer_characteristics.into());
        w.u(8, vui.matrix_coefficients.into());
        w.u(5, 0); // chroma location, timing, NAL HRD, VCL HRD, pic_struct
        w.u(1, vui.flags.bitstream_restriction_flag());
        w.u(1, 0); // motion_vectors_over_pic_boundaries_flag
        for _ in 0..4 {
            w.ue(0u32); // the denominators and the vector lengths
        }
        w.ue(vui.max_num_reorder_frames);
        w.ue(vui.max_dec_frame_buffering);
    });
    out.extend(nal(3, 8, |w| {
        w.ue(pps.pic_parameter_set_id);
        w.ue(pps.seq_parameter_set_id);
        w.u(1, pps.flags.entropy_coding_mode_flag());
        w.u(1, 0); // bottom_field_pic_order_in_frame_present_flag
        w.ue(0u32); // num_slice_groups_minus1
        w.ue(pps.num_ref_idx_l0_default_active_minus1);
        w.ue(pps.num_ref_idx_l1_default_active_minus1);
        w.u(3, 0); // weighted prediction
        for _ in 0..3 {
            w.ue(0u32); // pic_init_qp, pic_init_qs, chroma_qp_index_offset
        }
        w.u(1, pps.flags.deblocking_filter_control_present_flag());
        w.u(2, 0); // constrained intra, redundant pictures
        w.u(1, pps.flags.transform_8x8_mode_flag());
        w.u(1, 0); // pic_scaling_matrix_present_flag
        w.ue(0u32); // second_chroma_qp_index_offset
    }));
    out
}

/// The slice headers (7.3.3) of the `poc`th picture since its IDR, one per entry of `first_mbs`.
/// `p` is a P's `(reference, setup)` slots of `slots`; without it the picture is an IDR.
fn picture_nals(
    poc: i32,
    idr_pic_id: u16,
    first_mbs: &[u32],
    p: Option<(usize, usize)>,
    slots: usize,
) -> Vec<u8> {
    let (ref_idc, kind, slice_type) = if p.is_some() { (2, 1, 5u32) } else { (3, 5, 7) };
    let slice = |&first_mb: &u32| {
        nal(ref_idc, kind, |w| {
            w.ue(first_mb);
            w.ue(slice_type);
            w.ue(0u32); // pic_parameter_set_id
            w.u(H264_MAX_FRAME_NUM.ilog2() as usize, h264_numbers(poc).0);
            if let Some((ref_slot, setup_idx)) = p {
                let (order, marking) = h264_reference_ops(ref_slot, setup_idx, slots);
                w.u(1, 0); // the PPS's one reference
                w.u(1, 1); // ref_pic_list_modification_flag_l0
                for op in order {
                    w.ue(op.modification_of_pic_nums_idc);
                    if op.modification_of_pic_nums_idc == 2 {
                        w.ue(op.long_term_pic_num);
                    }
                }
                w.u(1, 1); // adaptive_ref_pic_marking_mode_flag
                for op in marking {
                    w.ue(op.memory_management_control_operation);
                    match op.memory_management_control_operation {
                        4 => w.ue(op.max_long_term_frame_idx_plus1),
                        6 => w.ue(op.long_term_frame_idx),
                        _ => {}
                    }
                }
                w.ue(0u32); // cabac_init_idc
            } else {
                w.ue(idr_pic_id);
                w.u(1, 0); // no_output_of_prior_pics_flag
                w.u(1, 1); // long_term_reference_flag
            }
            for _ in 0..4 {
                w.ue(0u32); // slice_qp_delta, the deblocking filter and its two offsets
            }
        })
    };
    first_mbs.iter().flat_map(slice).collect()
}

/// The parameter sets of a 60 fps session, and the slots its level keeps.
fn session(rw: u32, rh: u32, full_range: bool) -> (Vec<u8>, usize) {
    let (width, height) = coded_size(Codec::H264, rw, rh);
    let stream = level::Stream {
        width,
        height,
        fps: 60,
    };
    let (level_idc, slots) = level::h264(stream, 0);
    let (sps, vui, pps) = h264_parameter_sets(
        (width, height),
        (rw, rh),
        level_idc,
        slots + 1,
        true,
        full_range,
    );
    (parameter_set_nals(&sps, &vui, &pps), slots as usize)
}

/// The client gets the shown size, the colour, the level and a pool of the slots plus the
/// placeholder, and has nothing to guess.
#[test]
fn a_client_reads_the_h264_parameter_sets() {
    for ((rw, rh), full_range, coded, idc) in [
        ((1366, 768), false, (1376, 768), 42),
        ((1920, 1080), true, (1920, 1088), 50),
        ((3840, 2160), false, (3840, 2160), 52),
    ] {
        let (mut au, slots) = session(rw, rh, full_range);
        au.extend(picture_nals(0, 0, &[0], None, slots));
        let plan = H264Planner::new().plan_au(&au).expect("a whole IDR");
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let p = plan.picture;
        assert!(p.is_idr);
        assert_eq!((p.coded_width, p.coded_height), coded);
        assert_eq!(
            p.display_crop,
            DisplayCrop {
                x: 0,
                y: 0,
                width: rw,
                height: rh
            }
        );
        assert_eq!(
            p.colour,
            ColourDescription {
                colour_primaries: 1,
                transfer_characteristics: 1,
                matrix_coefficients: 1,
                video_full_range: full_range
            }
        );
        assert_eq!((p.profile_idc, p.level_idc as u8), (100, idc));
        assert_eq!(p.max_dpb_frames, slots + 1);
    }
}

/// 700 frames, past two wraps of `frame_num`, with two losses and an IDR between them. Each P
/// names the picture the encoder meant, the order counts agree, and every picture the encoder
/// trusts is still in the client's pool under its slot. The first loss heals by an anchor and
/// the second by a wave.
#[test]
fn a_client_predicts_from_the_h264_picture_the_encoder_meant() {
    const LOSSES: [std::ops::RangeInclusive<i64>; 2] = [40..=42, 396..=399];
    const REPORTS: [i64; 2] = [45, 400];
    for (rw, rh, want) in [(3840, 2160, 4), (1920, 1080, 8)] {
        let (sets, slots) = session(rw, rh, false);
        assert_eq!(slots, want);
        let mut dpb = Dpb::empty(slots);
        dpb.cycle = None;
        let mut client = H264Planner::new();
        // What the client holds by wire, and the wire each slot was coded from last.
        let mut held = HashMap::new();
        let mut coded = vec![-1i64; slots];
        for wire in 0..700 {
            if wire == REPORTS[1] {
                dpb.cycle = Some(4);
                dpb.slots.taint(u32::MAX);
            }
            if let Some(i) = REPORTS.iter().position(|&at| at == wire) {
                assert!(dpb.report(LOSSES[i].clone()), "frame {wire}");
            }
            let trusted = trusted_refs(&dpb.slots.wire);
            let plan = if wire == 0 || wire == 300 {
                dpb.code(wire, IDR)
            } else {
                dpb.unasked()
            };
            let is_idr = plan.refs == FrameRef::Idr;
            assert_eq!(plan.refs == FrameRef::Anchor, wire == REPORTS[0]);
            assert_eq!(plan.wave.is_some(), (400..404).contains(&wire));
            let (ref_slot, setup) = (dpb.reference, dpb.prev);
            let ref_wire = coded[ref_slot];
            coded[setup] = wire;
            let whole = dpb.slots.wire[setup] >= 0;
            let now = dpb.slots.wire.clone();
            dpb.kept.step(wire, whole, None, |w| now.contains(&w));
            if LOSSES.iter().any(|lost| lost.contains(&wire)) {
                continue;
            }

            let poc = dpb.slots.poc[setup];
            let p = (!is_idr).then_some((ref_slot, setup));
            let mut au = if is_idr { sets.clone() } else { Vec::new() };
            au.extend(picture_nals(poc, wire as u16, &[0, 4080], p, slots));
            let seen = client.plan_au(&au).expect("a whole picture");
            held.insert(wire, seen.dpb.stored.expect("every picture is a reference"));
            assert_eq!(seen.picture.is_idr, is_idr, "frame {wire}");
            assert_eq!(seen.picture.pic_order_cnt, h264_numbers(poc).1);
            assert_eq!(seen.slices.len(), 2);
            for slice in &seen.slices {
                let named = slice.ref_list0.first().filter(|_| !is_idr);
                assert_eq!(slice.ref_list0.len(), usize::from(!is_idr));
                if let Some((id, named)) = held.get(&ref_wire).zip(named) {
                    let index = (named.is_long_term, usize::from(named.frame_num_or_lt_idx));
                    assert_eq!((named.id, index), (*id, (true, ref_slot)), "frame {wire}");
                }
            }
            for (slot, w) in trusted.into_iter().filter(|_| !is_idr) {
                let Some(&id) = held.get(&w) else {
                    assert!((43..45).contains(&wire), "frame {wire} trusts lost {w}");
                    continue;
                };
                let kept = |r: &&pf_bitstream::h264::RefPic| {
                    r.id == id && r.is_long_term && usize::from(r.frame_num_or_lt_idx) == slot
                };
                assert!(seen.dpb_refs.iter().any(|r| kept(&r)), "{w} at {wire}");
            }
            // The planner reads headers, so to it a wave's pictures all follow the loss.
            let whole = !(43..45).contains(&wire) && wire < 400;
            assert_eq!(seen.picture.references_clean, whole, "frame {wire}");
            let gap = wire == 43 || wire == 400;
            assert_eq!(seen.warnings.is_empty(), !gap, "{:?}", seen.warnings);
        }
    }
}

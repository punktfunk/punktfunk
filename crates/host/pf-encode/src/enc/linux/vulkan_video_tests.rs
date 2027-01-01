use super::{
    build_h265_rps_s0, intra_refresh_caps, setup_slot, trusted_refs, PhaseStats, RefSlots,
    VulkanVideoEncoder, ONE_REFERENCE_SLOTS, PHASE_IMPORT, PHASE_REPORT_EVERY, PHASE_SPIKE,
    PHASE_SPIKE_EVERY, PHASE_WAIT,
};
use crate::rfi::{
    plan_frame, FramePlan, FrameRef, Kept, MidWave, Pending, Recovery, RecoveryPolicy,
};

const CHAIN: Pending = Pending {
    idr: false,
    anchor: false,
    acked: false,
    loss: false,
};
const IDR: Pending = Pending { idr: true, ..CHAIN };
const LOSS: Pending = Pending {
    loss: true,
    ..CHAIN
};

/// The encoder's DPB bookkeeping without a device: [`Self::code`] plans and files one frame as
/// `plan_coding` and `post_submit_bookkeeping` do, on a four-frame wave unless `cycle` says the
/// session has none.
struct Dpb {
    slots: RefSlots,
    kept: Kept,
    recovery: Recovery,
    prev: usize,
    /// The slot the newest frame predicts from.
    reference: usize,
    cycle: Option<u32>,
    armed: Option<i64>,
}

impl Dpb {
    fn empty(slots: usize) -> Self {
        Dpb {
            slots: RefSlots::new(slots),
            kept: Kept::default(),
            recovery: Recovery::default(),
            prev: 0,
            reference: 0,
            cycle: Some(4),
            armed: None,
        }
    }

    /// Frames `0..n`, the first an IDR.
    fn coded(n: i64) -> Self {
        let mut dpb = Dpb::empty(8);
        for wire in 0..n {
            dpb.code(wire, if wire == 0 { IDR } else { CHAIN });
        }
        dpb
    }

    /// The encoder's answer to a report of `lost`.
    fn report(&mut self, lost: std::ops::RangeInclusive<i64>) -> bool {
        let (wave, heals) = (self.recovery.wave, self.cycle.is_some());
        let armed = &mut self.armed;
        self.slots
            .answer_loss(armed, lost, None, &self.kept, wave, heals)
    }

    /// The next frame from what is armed, with no keyframe asked for.
    fn unasked(&mut self) -> FramePlan {
        let armed = self.armed.take();
        let anchor = armed.and_then(|first| self.slots.anchor(first, None, &self.kept));
        let pending = Pending {
            anchor: anchor.is_some(),
            loss: armed.is_some(),
            ..CHAIN
        };
        let from = anchor.map_or(self.prev, |(slot, _)| slot);
        self.code_from(from, self.slots.next, pending)
    }

    fn code(&mut self, wire: i64, pending: Pending) -> FramePlan {
        self.code_from(self.prev, wire, pending)
    }

    fn code_from(&mut self, from: usize, wire: i64, pending: Pending) -> FramePlan {
        let policy = RecoveryPolicy {
            cycle: self.cycle,
            mid_wave: MidWave::Restart,
            abandons: true,
        };
        let plan = plan_frame(self.recovery, pending, &policy);
        let (poc, slot) = if pending.idr {
            (0, 0)
        } else {
            let poc = self.slots.poc[self.prev] + 1;
            (poc, setup_slot(poc, from, &self.slots.wire, &self.kept))
        };
        self.slots.store(&plan, slot, wire, poc);
        (self.recovery, self.prev, self.reference) = (plan.next, slot, from);
        plan
    }

    /// The anchor a loss from `first` finds, by wire.
    fn anchor(&self, first: i64) -> Option<i64> {
        crate::rfi::pick_anchor(&trusted_refs(&self.slots.wire), first).map(|(_, w)| w)
    }
}

/// At 240 fps over 133 ms the confirmations trail by 32 frames. While the encoder holds
/// confirmed references each frame finds one, and so does a loss of any frame since.
#[test]
fn a_long_round_trip_keeps_a_confirmed_reference() {
    let mut dpb = Dpb::coded(1);
    dpb.kept.step(0, true, None, |_| true);
    for wire in 1..300 {
        let floor = crate::Acked {
            last: wire - 32,
            mask: 0xffff,
        };
        if wire > 32 {
            let (_, w) = dpb.slots.confirmed(&floor, &dpb.kept).expect("a reference");
            assert!(w <= floor.last, "frame {wire} on unconfirmed {w}");
            let anchor = dpb.slots.anchor(floor.last + 1, Some(&floor), &dpb.kept);
            assert!(anchor.is_some(), "frame {wire}");
        }
        dpb.code(wire, CHAIN);
        let held = dpb.slots.wire.clone();
        dpb.kept
            .step(wire, true, Some(&floor), |w| held.contains(&w));
    }
}

/// A frame coded on a damaged chain is no anchor, however many came between. An IDR, a wave
/// begun since the distrust or a later frame the client decoded clean ends the damage.
#[test]
fn distrust_holds_down_the_chain() {
    let damaged = || {
        let mut dpb = Dpb::coded(10);
        dpb.slots.taint(u32::MAX);
        dpb.slots.distrust_chain();
        dpb.code(10, CHAIN);
        dpb.code(11, CHAIN);
        dpb
    };
    let confirmed = |last| Some(crate::Acked { last, mask: 0xffff });
    assert_eq!(damaged().anchor(12), None, "both predict from the damage");

    let mut dpb = damaged();
    dpb.code(12, IDR);
    assert_eq!(dpb.anchor(13), Some(12));

    let mut dpb = damaged();
    dpb.code(12, LOSS);
    for wire in 13..15 {
        dpb.code(wire, CHAIN);
    }
    assert_eq!(dpb.anchor(15), None, "the sweep is not done");
    dpb.code(15, CHAIN);
    assert_eq!(dpb.anchor(16), Some(15));

    let mut dpb = damaged();
    dpb.slots.confirm(confirmed(9));
    dpb.code(12, CHAIN);
    assert_eq!(dpb.anchor(13), None, "frame 9 predates the damage");
    dpb.slots.confirm(confirmed(11));
    dpb.code(13, CHAIN);
    assert_eq!(dpb.anchor(14), Some(13));

    // A wave that began before the distrust swept none of what came after.
    let mut dpb = Dpb::coded(10);
    dpb.code(10, LOSS);
    dpb.code(11, CHAIN);
    dpb.slots.taint(u32::MAX);
    dpb.slots.distrust_chain();
    for wire in 12..15 {
        dpb.code(wire, CHAIN);
    }
    assert_eq!(dpb.anchor(15), None);
}

/// Without a wave a declined loss is the caller's keyframe, so the frame before it is a plain
/// chain frame, not an IDR, whether or not an earlier report was still armed. Trust withdrawn
/// from an armed loss leaves the same. Where a wave heals the client, it answers all three.
#[test]
fn an_unanswered_loss_codes_no_idr_unasked() {
    type Loss = fn(&mut Dpb) -> bool;
    let losses: [(&str, Loss); 3] = [
        ("fresh", |dpb| dpb.report(0..=9)),
        ("earlier report armed", |dpb| {
            assert!(dpb.report(9..=9), "frame 8 is its anchor");
            dpb.report(0..=9)
        }),
        ("trust withdrawn", |dpb| {
            assert!(dpb.report(9..=9), "frame 8 is its anchor");
            let heals = dpb.cycle.is_some();
            dpb.slots.distrust_all(&mut dpb.armed, heals);
            heals
        }),
    ];
    for (what, lose) in losses {
        for cycle in [None, Some(4)] {
            let mut dpb = Dpb::coded(10);
            dpb.cycle = cycle;
            assert_eq!(lose(&mut dpb), cycle.is_some(), "{what}: the answer");
            let plan = dpb.unasked();
            assert_eq!(plan.refs, FrameRef::Chain, "{what}, wave {cycle:?}");
            assert_eq!(plan.wave.is_some(), cycle.is_some(), "{what}: the wave");
            assert_eq!(dpb.anchor(11), None, "{what}: the chain is damaged");
        }
    }
    let mut dpb = Dpb::coded(10);
    dpb.cycle = None;
    assert!(dpb.report(9..=9));
    assert_eq!(dpb.unasked().refs, FrameRef::Anchor);
}

/// Frame 300 is lost at 120 fps; confirmations trail by 12 frames and the report lands 20
/// frames later, when the 8-slot ring holds only frames after the loss. The kept pin is still
/// resident and older than the loss, so the loss heals by anchor, not a wave.
#[test]
fn a_late_loss_report_finds_the_kept_pin() {
    let (lost, lag, report) = (300i64, 12i64, 20i64);
    let run = |keep: bool| {
        let (mut slot_wire, mut kept, mut prev) = (vec![-1i64; 8], crate::rfi::Kept::default(), 0);
        for wire in 0..lost + report {
            let setup = if wire == 0 {
                0
            } else {
                setup_slot(wire as i32, prev, &slot_wire, &kept)
            };
            slot_wire[setup] = wire;
            let confirmed = crate::Acked {
                last: (wire - lag).min(lost - 1),
                mask: 0xffff,
            };
            if keep {
                let held = slot_wire.clone();
                kept.step(wire, true, Some(&confirmed), |w| held.contains(&w));
            }
            prev = setup;
        }
        crate::rfi::pick_anchor(&trusted_refs(&slot_wire), lost)
    };
    let anchor = run(true).expect("the kept pin answers the late report");
    assert!(
        anchor.1 < lost && lost - anchor.1 <= 2 * lag + 1,
        "{anchor:?}"
    );
    assert_eq!(
        run(false),
        None,
        "the bare ring holds nothing older than the loss"
    );
}
use crate::env_knobs::Knobs;
use crate::test_dmabuf::{
    assert_edge_is_straight, decode_first, edge_frame, LinearDmabuf, ODD_H, ODD_W,
};
use crate::test_frames::{cpu_frame, cpu_frame_24};
use crate::{Codec, Encoder};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};

/// VBR when offered and not refused, CBR's loose window otherwise, the driver's cap on bitrate.
#[test]
fn rc_plan_prefers_offered_vbr_and_clamps_to_the_driver() {
    use super::rc_plan;
    use ash::vk::VideoEncodeRateControlModeFlagsKHR as Rc;
    let both = Rc::CBR | Rc::VBR;
    let vbr = (Rc::VBR, crate::vbv_window_ms(60), 20_000_000);
    let cbr = (Rc::CBR, (1000, 500), 20_000_000);
    assert_eq!(rc_plan(both, None, 60, 20_000_000, u64::MAX), vbr);
    assert_eq!(rc_plan(both, Some("auto"), 60, 20_000_000, u64::MAX), vbr);
    assert_eq!(rc_plan(both, Some(" CBR "), 60, 20_000_000, u64::MAX), cbr);
    // `vbr` is honoured only when advertised.
    assert_eq!(rc_plan(Rc::CBR, Some("vbr"), 60, 20_000_000, u64::MAX), cbr);
    // A driver with neither is not opened: Mesa 26.2's Intel driver lists DEFAULT and DISABLED.
    assert!(super::rate_controlled(Rc::VBR) && super::rate_controlled(both));
    assert!(!super::rate_controlled(Rc::DISABLED) && !super::rate_controlled(Rc::empty()));
    assert_eq!(
        rc_plan(both, None, 60, 900_000_000, 400_000_000).2,
        400_000_000
    );
}

/// The minimum QP stays inside the driver's range, and 0 asks for none.
#[test]
fn a_minimum_qp_stays_inside_the_drivers_range() {
    use super::min_qp_in;
    assert_eq!(min_qp_in(12, (0, 51)), Some(12));
    assert_eq!(min_qp_in(8, (10, 51)), Some(10));
    assert_eq!(min_qp_in(30, (0, 28)), Some(28));
    assert_eq!(min_qp_in(0, (10, 51)), None);
    assert_eq!(min_qp_in(12, (1, 0)), None);
}

/// The largest CTB and transform the driver offers, the transform never above the CTB.
#[test]
fn h265_blocks_follow_the_driver_caps() {
    use super::h265_block_log2;
    use ash::vk::VideoEncodeH265CtbSizeFlagsKHR as Ctb;
    use ash::vk::VideoEncodeH265TransformBlockSizeFlagsKHR as Tb;
    let all_tb = Tb::TYPE_4 | Tb::TYPE_8 | Tb::TYPE_16 | Tb::TYPE_32;
    assert_eq!(h265_block_log2(Ctb::TYPE_64, all_tb), (6, 5)); // VCN
    assert_eq!(h265_block_log2(Ctb::TYPE_32, all_tb), (5, 5)); // NVIDIA
    assert_eq!(h265_block_log2(Ctb::TYPE_16 | Ctb::TYPE_32, all_tb), (5, 5));
    assert_eq!(h265_block_log2(Ctb::TYPE_16, all_tb), (4, 4));
    assert_eq!(
        h265_block_log2(Ctb::TYPE_64, Tb::TYPE_4 | Tb::TYPE_16),
        (6, 4)
    );
    assert_eq!(h265_block_log2(Ctb::empty(), Tb::empty()), (6, 5));
}

/// The profile chain's structure types, head first.
fn chain_types(p: &ash::vk::VideoProfileInfoKHR) -> Vec<ash::vk::StructureType> {
    let mut out = vec![p.s_type];
    let mut next = p.p_next as *const ash::vk::BaseInStructure;
    while !next.is_null() {
        // SAFETY: every link `ProfileStack::wire` makes is a Vulkan struct that opens with
        // `sType`/`pNext`, alive in the stack the caller still holds.
        let base = unsafe { &*next };
        out.push(base.s_type);
        next = base.p_next;
    }
    out
}

/// One constructor for the session and every image profile: the VALVE rgb link is the only
/// thing `rgb` changes, and it hangs off usage.
#[test]
fn profile_chain_adds_rgb_conversion_only_when_asked() {
    use super::ProfileStack;
    use crate::vk_valve_rgb as vrgb;
    for codec in [Codec::H264, Codec::H265, Codec::Av1] {
        let mut plain = ProfileStack::new(codec, false, false);
        let mut rgb = ProfileStack::new(codec, false, true);
        let (plain, rgb) = (chain_types(plain.wire()), chain_types(rgb.wire()));
        assert_eq!(plain.len(), 3, "profile → codec → usage");
        assert_eq!(
            plain[2],
            ash::vk::StructureType::VIDEO_ENCODE_USAGE_INFO_KHR
        );
        assert_eq!(rgb[..3], plain[..]);
        assert_eq!(rgb[3..], [vrgb::stype(vrgb::ST_PROFILE_INFO)]);
    }
}

/// Native planar pairs: NV12 is the 8-bit source, P010 the 10-bit one; a crossed pair
/// names a picture the session cannot program.
#[test]
fn native_planar_format_matches_only_the_depth_pair() {
    use super::native_planar_format_matches;
    assert!(native_planar_format_matches(PixelFormat::Nv12, false));
    assert!(native_planar_format_matches(PixelFormat::P010, true));
    assert!(!native_planar_format_matches(PixelFormat::Nv12, true));
    assert!(!native_planar_format_matches(PixelFormat::P010, false));
}

/// A studio session clears the shaders' `FULL_RANGE` constant, which Vulkan drops silently if a
/// rebuilt blob no longer declares it: the pixels would stay full under a studio VUI.
#[test]
fn the_csc_blobs_declare_the_range_constant() {
    use super::{CSC10_709_SPV, CSC10_SPV, CSC_FULL_RANGE_SPEC_ID, CSC_SPV};
    // `OpDecorate %target SpecId <id>`: word count 4, opcode 71, decoration 1.
    let declares = |spv: &[u8]| {
        let words: Vec<u32> = spv
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        words
            .windows(4)
            .any(|w| w[0] == (4 << 16 | 71) && w[2] == 1 && w[3] == CSC_FULL_RANGE_SPEC_ID)
    };
    assert!(declares(CSC_SPV), "rgb2yuv.spv");
    assert!(declares(CSC10_709_SPV), "rgb2yuv10_709.spv");
    assert!(declares(CSC10_SPV), "rgb2yuv10.spv");
}

/// The 10-bit blobs round to whole codes (`Floor` of GLSL.std.450): the encoder drops the
/// fraction, which without the rounding darkens every sample by half a code on average.
#[test]
fn the_ten_bit_csc_blobs_round_their_codes() {
    use super::{CSC10_709_SPV, CSC10_SPV};
    // `OpExtInst %type %result %set Floor %x`: word count 6, opcode 12, instruction 8.
    let rounds = |spv: &[u8]| {
        let words: Vec<u32> = spv
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        words
            .windows(5)
            .any(|w| w[0] == (6 << 16 | 12) && w[4] == 8)
    };
    assert!(rounds(CSC10_SPV), "rgb2yuv10.spv");
    assert!(rounds(CSC10_709_SPV), "rgb2yuv10_709.spv");
}

/// Imported EXCLUSIVE images are re-acquired from the producer family on every use —
/// a cached acquire is an ownership transfer out of GENERAL, never IGNORED families.
#[test]
fn imported_acquire_moves_ownership_every_time() {
    use super::imported_acquire_barrier;
    use ash::vk::{self, Handle};
    let img = vk::Image::from_raw(7);
    for fresh in [true, false] {
        let b = imported_acquire_barrier(
            img,
            fresh,
            9,
            3,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_READ,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        );
        assert_eq!(b.src_queue_family_index, 9);
        assert_eq!(b.dst_queue_family_index, 3);
        assert_eq!(
            b.old_layout,
            if fresh {
                vk::ImageLayout::UNDEFINED
            } else {
                vk::ImageLayout::GENERAL
            }
        );
    }
}

/// The release hands the image back to the producer family in GENERAL — the layout the
/// next cached acquire comes out of.
#[test]
fn imported_release_returns_ownership_in_general() {
    use super::imported_release_barrier;
    use ash::vk::{self, Handle};
    let b = imported_release_barrier(
        vk::Image::from_raw(7),
        vk::ImageLayout::VIDEO_ENCODE_SRC_KHR,
        3,
        9,
        vk::PipelineStageFlags2::VIDEO_ENCODE_KHR,
        vk::AccessFlags2::VIDEO_ENCODE_READ_KHR,
    );
    assert_eq!(b.src_queue_family_index, 3);
    assert_eq!(b.dst_queue_family_index, 9);
    assert_eq!(b.new_layout, vk::ImageLayout::GENERAL);
}

/// The latch needs every gate at once: RADV's reported caps (Mesa 26.3) pass, and dropping the
/// extension, the feature, ROW mode, partition independence or the cycle length fails.
#[test]
fn intra_refresh_latch_needs_every_gate() {
    use crate::vk_intra_refresh as vir;
    let good = vir::VideoEncodeIntraRefreshCapabilitiesKHR {
        s_type: vir::stype(vir::ST_CAPABILITIES),
        p_next: std::ptr::null_mut(),
        intra_refresh_modes: vir::MODE_BLOCK_BASED
            | vir::MODE_BLOCK_ROW_BASED
            | vir::MODE_BLOCK_COLUMN_BASED,
        max_intra_refresh_cycle_duration: 256,
        max_intra_refresh_active_reference_pictures: 1,
        partition_independent_intra_refresh_regions: ash::vk::TRUE,
        non_rectangular_intra_refresh_regions: ash::vk::FALSE,
    };
    assert_eq!(
        intra_refresh_caps(true, true, &good).map(|c| c.max_cycle),
        Ok(256)
    );
    assert!(intra_refresh_caps(false, true, &good).is_err());
    assert!(intra_refresh_caps(true, false, &good).is_err());
    let mut c = vir::VideoEncodeIntraRefreshCapabilitiesKHR { ..good };
    c.intra_refresh_modes = vir::MODE_BLOCK_COLUMN_BASED;
    assert!(intra_refresh_caps(true, true, &c).is_err());
    let mut c = vir::VideoEncodeIntraRefreshCapabilitiesKHR { ..good };
    c.partition_independent_intra_refresh_regions = ash::vk::FALSE;
    assert!(intra_refresh_caps(true, true, &c).is_err());
    let mut c = vir::VideoEncodeIntraRefreshCapabilitiesKHR { ..good };
    c.max_intra_refresh_cycle_duration = 1;
    assert!(intra_refresh_caps(true, true, &c).is_err());
}

/// Full-retention RPS: every resident listed, setup occupant excluded, `used_by_curr_pic`
/// marks only the real reference.
#[test]
fn h265_rps_retains_all_residents() {
    // Slots hold POCs 8..15, current 16, reconstructing over POC 8, referencing POC 15.
    let slot_poc = [8i32, 9, 10, 11, 12, 13, 14, 15];
    let (n, deltas, used) = build_h265_rps_s0(&slot_poc, 0, 15, 16);
    assert_eq!(n, 7, "all residents except the dying setup occupant");
    // Newest-first cumulative deltas: POCs 15,14,...,9 → every step is 1.
    assert_eq!(&deltas[..7], &[0u16; 7], "delta_minus1 chain of 1-steps");
    assert_eq!(used, 1 << 0, "only the newest (POC 15) is actively used");

    // Recovery: reference an older picture (POC 12) while newer residents stay listed.
    let (n, deltas, used) = build_h265_rps_s0(&slot_poc, 0, 12, 16);
    assert_eq!(n, 7);
    assert_eq!(used, 1 << 3, "POC 12 is 4th-newest → S0 index 3");
    assert_eq!(&deltas[..7], &[0u16; 7]);

    // Sparse DPB after IDR: only POCs 0..2 resident.
    let slot_poc = [0i32, 1, 2, -1, -1, -1, -1, -1];
    let (n, deltas, used) = build_h265_rps_s0(&slot_poc, 3, 2, 3);
    assert_eq!(n, 3);
    assert_eq!(&deltas[..3], &[0, 0, 0]);
    assert_eq!(used, 1 << 0);

    // Non-adjacent POCs: current 10, residents {9, 6, 2} → deltas-minus1 {0, 2, 3}.
    let slot_poc = [2i32, -1, 6, -1, 9, -1, -1, -1];
    let (n, deltas, used) = build_h265_rps_s0(&slot_poc, 7, 6, 10);
    assert_eq!(n, 3);
    assert_eq!(&deltas[..3], &[0, 2, 3]);
    assert_eq!(used, 1 << 1, "POC 6 is the 2nd-newest → S0 index 1");
}

/// A session of one reference holds its newest picture alone: the two slots trade places, the
/// slice header names the picture before, and no loss finds an anchor.
#[test]
fn one_reference_keeps_only_the_newest_picture() {
    let mut dpb = Dpb::empty(ONE_REFERENCE_SLOTS as usize);
    dpb.cycle = None;
    for wire in 0..20 {
        let idr = wire % 10 == 0;
        if !idr {
            let (poc, reference) = (dpb.slots.poc[dpb.prev] + 1, dpb.prev);
            let setup = setup_slot(poc, reference, &dpb.slots.wire, &dpb.kept);
            assert_eq!(setup, 1 - reference, "frame {wire}");
            let listed = dpb.slots.listed_pocs(reference);
            let (count, deltas, used) = build_h265_rps_s0(&listed, setup, poc - 1, poc);
            assert_eq!((count, deltas[0], used), (1, 0, 1), "frame {wire}");
        }
        dpb.code(wire, if idr { IDR } else { CHAIN });
        assert_eq!(trusted_refs(&dpb.slots.wire), [(dpb.prev, wire)]);
        dpb.kept.step(wire, true, None, |w| w == wire);
    }
    assert!(!dpb.report(18..=18));
    assert_eq!(dpb.unasked().refs, FrameRef::Chain, "no IDR comes unasked");
}

/// A wave from frame 10 on sweeps a loss before frame 10, however late its report, and no loss
/// from its own start on.
#[test]
fn a_wave_sweeps_only_a_loss_before_its_start() {
    let mut dpb = Dpb::coded(10);
    let swept = |dpb: &Dpb, last| dpb.slots.swept_by(dpb.recovery.wave, last);
    assert!(!swept(&dpb, 9), "no wave yet");
    dpb.code(10, LOSS);
    dpb.code(11, CHAIN);
    assert!(swept(&dpb, 9));
    assert!(!swept(&dpb, 10) && !swept(&dpb, 11));
    dpb.code(12, CHAIN);
    dpb.code(13, CHAIN);
    assert!(!swept(&dpb, 9), "the wave closed");
}

/// The encoder takes a frame exactly while the ring hands out a slot without a fence wait.
#[test]
fn a_full_ring_takes_no_frame() {
    use super::{has_room, Action, Observation, Ring};
    let mut ring = Ring::new(2);
    for slot in 0..2 {
        assert!(has_room(&ring, 2));
        assert_eq!(ring.step(Observation::Acquire), [Action::Use(slot)]);
        ring.step(Observation::Submitted(slot));
    }
    assert!(!has_room(&ring, 2));
    assert_eq!(ring.step(Observation::Acquire), [Action::Wait(0)]);
    ring.step(Observation::Signalled(0));
    assert!(has_room(&ring, 2));
}

/// Frames 8 and 9 are lost: the anchor's slice header names frames 3 to 7 and neither lost one.
/// With every picture distrusted the next frame still names the one it predicts from.
#[test]
fn h265_rps_drops_a_lost_picture() {
    let mut dpb = Dpb::coded(10);
    let refs = trusted_refs(&dpb.slots.wire);
    let plan = crate::rfi::plan_slot_recovery(&refs, 8, None);
    dpb.slots.taint(plan.tainted);
    let (anchor, wire) = plan.anchor.expect("frame 7 is resident");
    assert_eq!(wire, 7);
    let setup = setup_slot(10, anchor, &dpb.slots.wire, &dpb.kept);
    let rps = |dpb: &Dpb, ref_slot: usize, ref_poc| {
        build_h265_rps_s0(&dpb.slots.listed_pocs(ref_slot), setup, ref_poc, 10)
    };
    let (n, deltas, used) = rps(&dpb, anchor, 7);
    assert_eq!((n, used), (5, 1), "frame 2's slot takes the new picture");
    assert_eq!(
        deltas[..5],
        [2, 0, 0, 0, 0],
        "10 - 7 - 1, then one back each"
    );

    dpb.slots.taint(u32::MAX);
    let (n, deltas, used) = rps(&dpb, dpb.prev, 9);
    assert_eq!((n, deltas[0], used), (1, 0, 1), "frame 9 alone");
}

/// The tile counts at the format's limits, and the counts AV1 5.9.15 derives as the least for
/// every size a session may take: a header coded in fewer cannot be parsed.
#[test]
fn av1_tiles_stay_within_the_format() {
    let layout = |width, height, sb128| {
        super::record::av1_tile_layout(ash::vk::Extent2D { width, height }, sb128)
    };
    for (w, h, want) in [
        (1920, 1080, (1, 1)),
        (3840, 2160, (1, 1)),
        (4096, 2304, (1, 1)),
        (4096, 2320, (1, 2)),
        (4160, 1440, (2, 1)),
        (5120, 1440, (2, 1)),
        (7680, 2160, (2, 1)),
        (7680, 4320, (2, 2)),
        (8192, 8192, (2, 4)),
    ] {
        for sb128 in [false, true] {
            assert_eq!(layout(w, h, sb128), want, "{w}x{h} sb128={sb128}");
        }
    }
    let log2 = |unit: u32, n: u32| (0..).find(|k| unit << k >= n).unwrap();
    for sb128 in [false, true] {
        let sb = if sb128 { 128 } else { 64 };
        for w in (64u32..=8192).step_by(64) {
            for h in (64u32..=8192).step_by(16) {
                let (sb_cols, sb_rows) = (w.div_ceil(sb), h.div_ceil(sb));
                let (cols, rows) = layout(w, h, sb128);
                let (cols, rows) = (log2(1, cols.into()), log2(1, rows.into()));
                let min_cols = log2(4096 / sb, sb_cols);
                let min_tiles = min_cols.max(log2(4096 * 2304 / (sb * sb), sb_cols * sb_rows));
                assert!(
                    cols >= min_cols && cols + rows >= min_tiles,
                    "{w}x{h} sb128={sb128}"
                );
            }
        }
    }
}

/// BGRX frame of the shared moving texture at `frame` frames of motion
/// (`pf_encode_core::smoke_pattern`): the encoder must reach for rows above to predict it.
fn cpu_frame_scroll(w: u32, h: u32, pts_ns: u64, frame: u32) -> CapturedFrame {
    let buf = crate::smoke_pattern::scroll_pattern(w as usize, h as usize, frame as usize);
    CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns,
        format: PixelFormat::Bgrx,
        payload: FramePayload::Cpu(buf),
        cursor: None,
    }
}

const SMOKE_LOST: usize = 4;
/// Recovery-anchor index. RFI fires just before this submission; one normal P (frame 5,
/// referencing lost frame 4) is encoded in between, so a conforming decoder processes that
/// RPS before the anchor arrives. Frame 3 survives only because every P-frame's RPS lists
/// all resident DPB pictures ([`build_h265_rps_s0`]).
const SMOKE_ANCHOR: usize = 6;

/// Full `open` → IDR → P-frames → RFI-recovery. [`SMOKE_LOST`] is dropped; one P still
/// references it; [`SMOKE_ANCHOR`] re-anchors on pre-loss frame 3 (no IDR).
/// How many slices each ask gives, from the caps a driver reports.
#[test]
fn h265_slice_cut_follows_the_driver_caps() {
    use super::{h265_slice_limits, slice_cut};
    use ash::vk::VideoEncodeH265CapabilityFlagsKHR as Cap;
    let cut = |asked, max, flags, cols, rows| {
        let (max, unaligned) = h265_slice_limits(max, flags);
        slice_cut(asked, max, unaligned, cols, rows)
    };
    let several = Cap::MULTIPLE_SLICE_SEGMENTS_PER_TILE;
    let any = several | Cap::ROW_UNALIGNED_SLICE_SEGMENT;
    for flags in [Cap::empty(), Cap::ROW_UNALIGNED_SLICE_SEGMENT, several, any] {
        assert_eq!(cut(0, 128, flags, 30, 17), [0]);
        assert_eq!(cut(1, 128, flags, 30, 17), [0]);
        assert_eq!(cut(8, 1, flags, 30, 17), [0]);
        assert_eq!(cut(8, 0, flags, 30, 17), [0]);
        if !flags.contains(several) {
            assert_eq!(cut(8, 128, flags, 30, 17), [0]);
        }
    }

    // RADV: 64×64 CTBs, both flags, 128 slices. 720p has 240 CTBs and 32 slices do not divide
    // them: 8 CTBs each make 30.
    for ((cols, rows), counts) in [
        ((20, 12), [4, 8, 16, 30]),
        ((30, 17), [4, 8, 16, 32]),
        ((40, 23), [4, 8, 16, 32]),
        ((60, 34), [4, 8, 16, 32]),
    ] {
        for (asked, count) in [4, 8, 16, 32].into_iter().zip(counts) {
            let c = cut(asked, 128, any, cols, rows);
            assert_eq!(c.len(), count, "{cols}x{rows} asked {asked}");
            // The size a driver works out from the entry count alone.
            let size = (cols * rows).div_ceil(c.len() as u32);
            assert!(c.iter().enumerate().all(|(i, &a)| a == i as u32 * size));
        }
    }
    assert_eq!(cut(32, 8, any, 60, 34).len(), 8);

    // Whole rows: at most one slice a row, none empty, none starting inside one.
    assert_eq!(cut(4, 128, several, 30, 17), [0, 120, 240, 360]);
    let c = cut(32, 128, several, 30, 17);
    assert_eq!(c, (0..17).map(|r| r * 30).collect::<Vec<_>>());
}

/// `PF_SMOKE_SLICES=N` runs the hardware tests at N slices a picture, 1 without it.
pub(super) fn smoke_slices() -> u32 {
    std::env::var("PF_SMOKE_SLICES").map_or(1, |n| n.parse().unwrap())
}

/// `PF_SMOKE_W` and `PF_SMOKE_H`, 256×256 without them.
fn smoke_size() -> (u32, u32) {
    let dim = |k: &str| std::env::var(k).map_or(256, |v| v.parse().unwrap());
    (dim("PF_SMOKE_W"), dim("PF_SMOKE_H"))
}

/// Fails a test this box's GPU can't run, in one line: what the test wants, what it got, and
/// what the device answers for `codec`. An `ok` always means the test ran.
fn cannot_run(wants: &str, codec: Codec, got: &str) -> ! {
    let caps = super::probe_encode_caps(&crate::vk_util::box_node(), codec);
    panic!("wants {wants}: {got}; the device answers {caps:?} for {codec:?}");
}

const EFC: &str = "the EFC (VK_VALVE_video_encode_rgb_conversion)";

/// Fails a test of the EFC (`rgb`) whose session opened on the CSC.
fn check_efc(enc: &VulkanVideoEncoder, rgb: bool) {
    if rgb && enc.rgb.is_none() {
        let s = &enc.spec;
        let got = format!(
            "the session (ten_bit={}, hdr={}, full_range={}) opened on the CSC",
            s.ten_bit, s.is_hdr, s.full_range
        );
        cannot_run(EFC, s.codec, &got);
    }
}

/// The smoke stream from the CSC, or from the EFC with `rgb`.
fn run_smoke(codec: Codec, rgb: bool) -> Vec<crate::EncodedFrame> {
    let (w, h) = smoke_size();
    let mut enc = VulkanVideoEncoder::open_opts(codec, w, h, 60, 10_000_000, rgb).expect("open");
    check_efc(&enc, rgb);
    assert!(enc.caps().supports_rfi, "must advertise RFI");

    let colors = [
        [40u8, 40, 200, 255],
        [40, 200, 40, 255],
        [200, 40, 40, 255],
        [200, 200, 40, 255],
        [40, 200, 200, 255],
        [200, 40, 200, 255],
        [120, 200, 80, 255],
        [80, 120, 200, 255],
    ];
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    for (i, c) in colors.iter().enumerate() {
        if i == SMOKE_ANCHOR {
            // Next frame must re-anchor on a resident pre-loss reference (newest older = 3).
            assert!(
                enc.invalidate_ref_frames(SMOKE_LOST as i64, SMOKE_LOST as i64),
                "RFI should find an older-than-loss slot"
            );
        }
        enc.submit_indexed(&cpu_frame(w, h, i as u64 * 16_666_667, *c), i as u32)
            .expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), colors.len(), "one AU per submitted frame");

    let (mut keyframes, mut anchors) = (0usize, 0usize);
    for (i, au) in aus.iter().enumerate() {
        assert!(!au.data.is_empty(), "AU {i} empty");
        keyframes += au.keyframe as usize;
        anchors += au.recovery_anchor as usize;
        if i == 0 {
            assert!(au.keyframe, "frame 0 must be IDR");
        }
        if i == SMOKE_ANCHOR {
            assert!(
                au.recovery_anchor && !au.keyframe,
                "frame {SMOKE_ANCHOR} must be a clean recovery P-frame, not IDR"
            );
        }
    }
    assert_eq!(keyframes, 1, "exactly one IDR (frame 0)");
    assert_eq!(
        anchors, 1,
        "exactly one recovery anchor (frame {SMOKE_ANCHOR})"
    );
    aus
}

/// Dump full stream + client-view with AU [`SMOKE_LOST`] removed. Full stream must decode
/// 0-error. Dropped dump: one missing-ref at frame 5, none at the anchor (a complaint about
/// frame 3 means retention regressed).
fn dump_smoke(aus: &[crate::EncodedFrame], ext: &str) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let full: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
    let p1 = format!("{home}/vkenc-host-smoke.{ext}");
    let _ = std::fs::write(&p1, &full);
    eprintln!(
        "run_smoke: wrote {p1} ({} bytes, {} AUs)",
        full.len(),
        aus.len()
    );
    let dropped: Vec<u8> = aus
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != SMOKE_LOST)
        .flat_map(|(_, a)| a.data.iter().copied())
        .collect();
    let p2 = format!("{home}/vkenc-host-smoke-dropped.{ext}");
    let _ = std::fs::write(&p2, &dropped);
    eprintln!(
        "run_smoke: wrote {p2} (frame {SMOKE_LOST} dropped; frame 5 conceals, \
         recovery@{SMOKE_ANCHOR} anchors to frame 3 and must decode clean)"
    );
}

/// A planned restart on real silicon: the frames in flight come out first and in order, the
/// next frame is an IDR, and none is lost.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device"]
fn vulkan_planned_restart() {
    let (w, h) = (256u32, 256u32);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, false).expect("open");
    let frame = |i: u32| cpu_frame_scroll(w, h, u64::from(i) * 16_666_667, i);
    for i in 0..2 {
        enc.submit_indexed(&frame(i), i).expect("submit");
    }
    let mut due = crate::unspent::Unspent::new(false);
    while !due.due() {
        due.note(1 << 28, 0);
    }
    enc.rate_unspent = Some(due);
    enc.submit_indexed(&frame(2), 2).expect("submit");
    assert!(!enc.rate_unspent.is_some_and(|u| u.due()));
    enc.flush().expect("flush");
    let mut keys = Vec::new();
    while let Some(au) = enc.poll().expect("poll") {
        keys.push(au.keyframe);
    }
    assert_eq!(keys, [true, false, true]);
}

/// H.264 smoke; the anchor names a long-term picture.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h264 device"]
fn vulkan_smoke_h264() {
    dump_smoke(&run_smoke(Codec::H264, false), "h264");
}

/// HEVC smoke. `#[ignore]`d: needs a real `VK_KHR_video_encode_h265` device.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device (run on the RADV host, not the build box)"]
fn vulkan_smoke() {
    dump_smoke(&run_smoke(Codec::H265, false), "h265");
}

/// Every picture carries the slices the session recorded, for each ask at each size. Writes
/// `$HOME/vkenc-slices-<W>x<H>-<asked>.<codec>`, which must decode without an error.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device"]
fn vulkan_slice_count_table() {
    slice_count_table(Codec::H265);
}

/// H.264 twin of [`vulkan_slice_count_table`].
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h264 device"]
fn vulkan_slice_count_table_h264() {
    slice_count_table(Codec::H264);
}

fn slice_count_table(codec: Codec) {
    for (w, h) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
        for asked in [1, 4, 8, 16, 32] {
            slice_count_row(codec, "", PixelFormat::Bgrx, (w, h), asked, |i| {
                cpu_frame_scroll(w, h, u64::from(i) * 16_666_667, i)
            });
        }
    }
}

/// [`vulkan_slice_count_table`] for a producer's own NV12, whose headers state the true size.
#[test]
#[ignore = "needs an AMD GPU whose driver encodes HEVC through Vulkan"]
fn vulkan_slice_count_native_nv12() {
    slice_count_native_nv12(Codec::H265);
}

/// H.264 twin of [`vulkan_slice_count_native_nv12`]: the headers state whole macroblocks and the
/// crop, and the driver pads the source to them.
#[test]
#[ignore = "needs an AMD GPU whose driver encodes H.264 through Vulkan"]
fn vulkan_slice_count_native_nv12_h264() {
    slice_count_native_nv12(Codec::H264);
}

fn slice_count_native_nv12(codec: Codec) {
    let offer = super::vulkan_planar_capture_modifiers(&crate::vk_util::box_node(), codec, false);
    if !offer.contains(&0) {
        let got = format!("the planar offer is {offer:#x?}");
        cannot_run("a LINEAR NV12 encode source", codec, &got);
    }
    let (w, h, stride) = (1920u32, 1080u32, 2048u32);
    let bufs = [0u32, 1].map(|n| {
        let texel = |i: u32| (((i % stride) / 8 + i / stride / 8 + n * 5) % 200 + 20) as u8;
        LinearDmabuf::on(
            0x1002,
            &(0..stride * h * 3 / 2).map(texel).collect::<Vec<_>>(),
        )
    });
    for asked in [1, 8, 32] {
        slice_count_row(codec, "nv12-", PixelFormat::Nv12, (w, h), asked, |i| {
            let buf = &bufs[i as usize % 2];
            let mut frame =
                buf.planar_frame(PixelFormat::Nv12, b"NV12", (w, h), stride, stride * h);
            frame.pts_ns = u64::from(i) * 16_666_667;
            frame
        });
    }
}

fn slice_count_row(
    codec: Codec,
    label: &str,
    format: PixelFormat,
    (w, h): (u32, u32),
    asked: u32,
    frame: impl Fn(u32) -> CapturedFrame,
) {
    let mut enc = VulkanVideoEncoder::open(
        &crate::vk_util::box_node(),
        codec,
        format,
        w,
        h,
        60,
        50_000_000,
        format != PixelFormat::Nv12,
        8,
        false,
        false,
        asked,
        false,
        &Knobs::from_env(),
    )
    .expect("open");
    let mut stream = Vec::new();
    let mut counts = Vec::new();
    for i in 0..12 {
        enc.submit_indexed(&frame(i), i).expect("submit");
        if i == 11 {
            enc.flush().expect("flush");
        }
        while let Some(au) = enc.poll().expect("poll") {
            counts.push(crate::parameter_sets::slice_count(codec, &au.data));
            stream.extend_from_slice(&au.data);
        }
    }
    eprintln!("{label}{w}x{h} asked {asked}: {counts:?}");
    if let Ok(home) = std::env::var("HOME") {
        let ext = if codec == Codec::H264 { "h264" } else { "h265" };
        let p = format!("{home}/vkenc-slices-{label}{w}x{h}-{asked}.{ext}");
        std::fs::write(p, &stream).expect("write the stream");
    }
    assert_eq!(counts, [enc.slices.len() as u32; 12]);
}

/// An AV1 smoke's flat pictures take the lowest quantizer the encoder has, and dav1d shows each.
fn dav1d_shows_every_picture(aus: &[crate::EncodedFrame]) {
    let path = std::env::temp_dir().join(format!("vkenc-smoke-{}.obu", std::process::id()));
    let stream: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
    std::fs::write(&path, stream).expect("write the stream");
    let (w, h) = smoke_size();
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-c:v", "libdav1d", "-f", "obu", "-i"])
        .arg(&path)
        // The decoder returns the coded rows, 1088 for a 1080p session.
        .args(["-vf", &format!("crop={w}:{h}:0:0")])
        .args(["-fps_mode", "passthrough", "-pix_fmt", "gray"])
        .args(["-f", "rawvideo", "-"])
        .output()
        .expect("run ffmpeg");
    let _ = std::fs::remove_file(&path);
    assert_eq!(
        out.stdout.len(),
        aus.len() * (w * h) as usize,
        "a picture is missing: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// AV1 smoke. Dumps `.obu` (TD + seq-header prefixes ahead of each frame OBU).
#[test]
#[ignore = "needs a real VK_KHR_video_encode_av1 device and ffmpeg"]
fn vulkan_smoke_av1() {
    let aus = run_smoke(Codec::Av1, false);
    dump_smoke(&aus, "obu");
    dav1d_shows_every_picture(&aus);
}

/// RGB-direct (EFC) smoke.
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_smoke_rgb() {
    dump_smoke(&run_smoke(Codec::H265, true), "rgb.h265");
}

/// RGB-direct H.264 twin of [`vulkan_smoke_rgb`].
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_smoke_rgb_h264() {
    dump_smoke(&run_smoke(Codec::H264, true), "rgb.h264");
}

/// RGB-direct AV1 twin of [`vulkan_smoke_rgb`].
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_smoke_rgb_av1() {
    dump_smoke(&run_smoke(Codec::Av1, true), "rgb.obu");
}

/// Wave smoke frame plan: IDR + 2 P, then an RFI with every reference tainted, which starts a
/// wave, not an IDR. 256×256 is 4 CTB rows, so a cycle of 4; 1080p at 60 fps is a cycle of 9.
/// H.264's rows are macroblocks: cycles of 8 and 14.
const WAVE_START: usize = 3;

/// The wave replaces the IDR: start mark, plain wave frames, close mark, no IDR, no anchor.
/// A later loss of the plain P after the wave must re-anchor on the close (a fully swept
/// picture is trusted) while mid-wave pictures never are.
fn run_wave_smoke(codec: Codec, ext: &str) {
    let (w, h) = smoke_size();
    let mut enc = VulkanVideoEncoder::open_opts(codec, w, h, 60, 10_000_000, false).expect("open");
    let Some(caps) = enc.intra_refresh else {
        let wants = "row-based VK_KHR_video_encode_intra_refresh";
        cannot_run(wants, codec, "the session opened without a wave");
    };
    let rows = super::wave_rows(codec, h);
    let cycle = crate::rfi::wave_cycle(rows, 60, caps.max_cycle, caps.pinned);
    // `PF_WAVE_RESTART=1`: two frames into the wave a frame inside its sweep is lost, so
    // it restarts there with a fresh start mark; only the restarted close may lift.
    let restart = std::env::var("PF_WAVE_RESTART").is_ok_and(|v| v == "1");
    let start2 = if restart { WAVE_START + 2 } else { WAVE_START };
    let close = start2 + cycle as usize - 1;
    let after_wave = close + 1; // the plain P after the close
    let anchor_p = after_wave + 1; // re-anchors on the close after `after_wave` is lost
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    for i in 0..=anchor_p {
        if i == WAVE_START {
            assert!(
                enc.invalidate_ref_frames(0, WAVE_START as i64 - 1),
                "a wave-capable encoder answers an RFI with no anchor"
            );
            assert!(
                enc.wave.is_none(),
                "the wave starts at frame-build, not here"
            );
        }
        if restart && i == start2 {
            let lost = (i - 1) as i64;
            assert!(
                enc.invalidate_ref_frames(lost, lost),
                "a loss inside the sweep"
            );
        }
        if i == anchor_p {
            assert!(
                enc.invalidate_ref_frames(after_wave as i64, after_wave as i64),
                "the wave close is a trusted anchor"
            );
        }
        // Scrolling texture: vertical motion makes the encoder reach for rows above,
        // which is what the clean-region constraint has to refuse across a stripe.
        enc.submit_indexed(
            &cpu_frame_scroll(w, h, i as u64 * 16_666_667, i as u32),
            i as u32,
        )
        .expect("submit");
        if i == WAVE_START || i == start2 {
            assert_eq!(
                enc.wave,
                Some(crate::rfi::Wave { cycle, index: 1 }),
                "frame {i} started a wave at frame-build"
            );
        }
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), anchor_p + 1, "one AU per submitted frame");
    assert!(enc.wave.is_none(), "the wave closed");

    assert!(aus[0].keyframe, "frame 0 is the IDR");
    for (i, au) in aus.iter().enumerate().skip(1) {
        assert!(!au.data.is_empty(), "AU {i} empty");
        assert!(
            !au.keyframe,
            "AU {i}: no IDR after frame 0 — the wave replaced it"
        );
        let start = i == WAVE_START || i == start2;
        assert_eq!(
            au.recovery_point,
            start || i == close,
            "AU {i}: recovery_point marks every start and the close"
        );
        assert_eq!(au.recovery_close, i == close, "AU {i}: the close bit");
        assert_eq!(
            au.recovery_anchor,
            i == anchor_p,
            "AU {i}: the only anchor P answers the post-wave loss"
        );
    }
    // Full stream, and the client's view with the pre-wave P frames lost (and the
    // restart's frame): decoded side by side, the close must match the full decode.
    if let Ok(home) = std::env::var("HOME") {
        let full: Vec<&[u8]> = aus.iter().map(|a| a.data.as_slice()).collect();
        let p = format!("{home}/vkenc-wave-smoke.{ext}");
        let _ = crate::smoke_pattern::write_capture(&p, &full);
        let dropped: Vec<&[u8]> = aus
            .iter()
            .enumerate()
            .filter(|(i, _)| *i == 0 || (*i >= WAVE_START && *i != start2 - 1))
            .map(|(_, a)| a.data.as_slice())
            .collect();
        let p2 = format!("{home}/vkenc-wave-smoke-dropped.{ext}");
        let _ = crate::smoke_pattern::write_capture(&p2, &dropped);
        eprintln!(
            "run_wave_smoke: wrote {p} ({} bytes, {} AUs) and {p2} (frames 1..{} dropped; \
             the close at {close} must decode identical to the full stream)",
            full.iter().map(|a| a.len()).sum::<usize>(),
            aus.len(),
            WAVE_START,
        );
    }
}

/// HEVC wave smoke. Run it through `scripts/vk-validation-tests.sh`: the validation layer is
/// the only check of the dirty-region bookkeeping, which RADV ignores.
#[test]
#[ignore = "needs VK_KHR_video_encode_intra_refresh (RADV >= Mesa 25.3 on VCN hardware)"]
fn vulkan_wave_smoke() {
    run_wave_smoke(Codec::H265, "h265");
}

/// H.264 twin of [`vulkan_wave_smoke`]. On RADV the wave runs without the deblocking filter: a
/// close that decodes apart from the full stream means dirty rows crossed a stripe's edge.
#[test]
#[ignore = "needs VK_KHR_video_encode_intra_refresh (RADV >= Mesa 25.3 on VCN hardware)"]
fn vulkan_wave_smoke_h264() {
    run_wave_smoke(Codec::H264, "h264");
}

/// AV1 twin of [`vulkan_wave_smoke`]; the wave start is error-resilient.
#[test]
#[ignore = "needs VK_KHR_video_encode_intra_refresh (RADV >= Mesa 25.3 on VCN hardware)"]
fn vulkan_wave_smoke_av1() {
    run_wave_smoke(Codec::Av1, "obu");
}

/// A client whose decoder keeps one reference gets a stream that states one and never names an
/// older picture; the usual stream is written beside it. No pointer is blended: that session
/// moves to the EFC on an IDR. `PUNKTFUNK_VULKAN_RGB_DIRECT=0` takes the CSC instead.
fn reference_count(codec: Codec) {
    let (w, h) = (1920, 1080);
    for single in [false, true] {
        let mut enc = VulkanVideoEncoder::open(
            &crate::vk_util::box_node(),
            codec,
            PixelFormat::Bgrx,
            w,
            h,
            60,
            20_000_000,
            false,
            8,
            false,
            false,
            1,
            single,
            &Knobs::from_env(),
        )
        .expect("open");
        let count = crate::smoke_pattern::reference_count_stream;
        count(&mut enc, "vulkan", codec, single, |i| {
            cpu_frame_scroll(w, h, i as u64 * 16_666_667, i as u32)
        });
    }
}

#[test]
#[ignore = "needs a VK_KHR_video_encode_h264 device that is not NVIDIA's"]
fn vulkan_h264_reference_count() {
    reference_count(Codec::H264);
}

#[test]
#[ignore = "needs a VK_KHR_video_encode_h265 device"]
fn vulkan_h265_reference_count() {
    reference_count(Codec::H265);
}

/// The anchor soak ([`crate::smoke_pattern::Soak`], its `PF_WAVE_*` knobs). With
/// `PF_WAVE_CONFIRM` and a `PF_WAVE_LAG` past the DPB ring, every ask anchors on the kept
/// picture instead of starting a wave.
#[test]
#[ignore = "needs a real VK_KHR_video_encode device"]
fn vulkan_anchor_soak() {
    let soak = crate::smoke_pattern::Soak::from_env();
    let (w, h, fps) = (soak.w, soak.h, soak.fps);
    let mut enc =
        VulkanVideoEncoder::open_opts(soak.codec, w, h, fps, soak.mbps * 1_000_000, false)
            .expect("open");
    let pts = |i: usize| i as u64 * 1_000_000_000 / u64::from(fps);
    soak.run("vulkan", &mut enc, |i| {
        cpu_frame_scroll(w, h, pts(i), i as u32)
    });
}

/// A planar offer on Intel is a video tiling the encode device imports, never LINEAR or
/// X-tiled, and 8-bit has one; elsewhere it is LINEAR alone. The offer on NVIDIA is empty while
/// its driver imports no LINEAR source. On Intel, run with `ANV_DEBUG=video-encode`.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device"]
fn the_planar_offer_is_a_video_tiling_on_intel() {
    let gpu = pf_gpu::session::box_gpu().expect("a GPU");
    let intel = gpu.info.vendor_id == pf_gpu::VENDOR_INTEL;
    let nvidia = gpu.info.vendor_id == pf_gpu::VENDOR_NVIDIA;
    let encodes = super::probe_encode_caps(gpu.node(), Codec::H265).is_some_and(|c| c.supported);
    for ten_bit in [false, true] {
        let offer = super::vulkan_planar_capture_modifiers(gpu.node(), Codec::H265, ten_bit);
        eprintln!("planar offer, ten_bit={ten_bit}: {offer:#x?}");
        if offer == [0] {
            // LINEAR alone is also the answer for a GPU with no encode queue.
            if intel || !encodes {
                cannot_run("HEVC encode", Codec::H265, "the planar offer is LINEAR");
            }
            continue;
        }
        if nvidia {
            assert!(encodes && offer.is_empty(), "{offer:#x?}");
            continue;
        }
        let video = crate::vaapi_native::INTEL_PLANAR_TILED;
        assert!(offer.iter().all(|m| video.contains(m)), "{offer:#x?}");
        assert!(ten_bit || !offer.is_empty(), "no 8-bit planar layout");
    }
}

/// A session the EFC does not serve is offered every layout the CSC samples: with the EFC
/// switched off the offer holds at least what an EFC session is offered, and is never empty.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device"]
fn a_csc_session_is_offered_what_it_samples() {
    let offer = |hdr, full_range, rgb_direct| {
        let fourcc = [pf_zerocopy::drm::XR24, pf_zerocopy::drm::XR30][usize::from(hdr)];
        super::vulkan_capture_modifiers(
            &crate::vk_util::box_node(),
            Codec::H265,
            fourcc,
            hdr,
            hdr,
            full_range,
            rgb_direct,
        )
    };
    for (hdr, full_range) in [(false, false), (false, true), (true, false), (true, true)] {
        let (csc, efc) = (offer(hdr, full_range, false), offer(hdr, full_range, true));
        eprintln!("hdr={hdr} full_range={full_range}: CSC {csc:#x?}, EFC {efc:#x?}");
        if csc.is_empty() {
            let got = format!("the CSC offer is empty at hdr={hdr}");
            cannot_run("HEVC encode", Codec::H265, &got);
        }
        assert!(efc.iter().all(|m| csc.contains(m)));
    }
}

/// Packed 2:10:10:10 (`xRGB_210LE` / `PixelFormat::X2Rgb10`) CPU frame. Channels are 10-bit
/// code values (PQ container units).
fn cpu_frame_rgb10(w: u32, h: u32, pts_ns: u64, rgb10: [u16; 3]) -> CapturedFrame {
    // x:R:G:B 2:10:10:10 LE — B in bits 0-9, G in 10-19, R in 20-29.
    let word = ((rgb10[0] as u32 & 0x3FF) << 20)
        | ((rgb10[1] as u32 & 0x3FF) << 10)
        | (rgb10[2] as u32 & 0x3FF);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for px in buf.chunks_exact_mut(4) {
        px.copy_from_slice(&word.to_le_bytes());
    }
    CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns,
        format: PixelFormat::X2Rgb10,
        payload: FramePayload::Cpu(buf),
        cursor: None,
    }
}

/// A 10-bit 60 fps session, or a failure that quotes the open's error. `ten_bit: false` in the
/// device's answer is a GPU without the profile; `ten_bit: true` is an open that broke.
fn open_10bit(codec: Codec, w: u32, h: u32, rgb: bool, hdr: bool) -> VulkanVideoEncoder {
    let enc = VulkanVideoEncoder::open_opts_depth(codec, w, h, 60, 10_000_000, rgb, true, hdr)
        .unwrap_or_else(|e| cannot_run("10-bit encode", codec, &format!("open: {e:#}")));
    check_efc(&enc, rgb);
    assert!(enc.spec.ten_bit, "a 10-bit session must report 10-bit");
    enc
}

/// 10-bit twin of [`run_smoke`]: Main10 / AV1-at-10, `G10X6…3PACK16` picture + DPB.
/// Colour truth is out of band (`dump_smoke`); in-tree asserts encode + AU count + depth.
fn run_smoke_10bit(codec: Codec, rgb: bool) -> Vec<crate::EncodedFrame> {
    let env_dim = |k: &str, d: u32| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (w, h) = (env_dim("PF_SMOKE_W", 256), env_dim("PF_SMOKE_H", 256));
    let mut enc = open_10bit(codec, w, h, rgb, true);

    // Span the range so a wrong shift shows up as wildly wrong luminance in the dump.
    let colors: [[u16; 3]; 8] = [
        [160, 160, 800],
        [160, 800, 160],
        [800, 160, 160],
        [800, 800, 160],
        [160, 800, 800],
        [800, 160, 800],
        [480, 800, 320],
        [320, 480, 800],
    ];
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    for (i, c) in colors.iter().enumerate() {
        enc.submit_indexed(&cpu_frame_rgb10(w, h, i as u64 * 16_666_667, *c), i as u32)
            .expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), colors.len(), "one AU per submitted frame");
    assert!(aus[0].keyframe, "frame 0 must be IDR");
    for (i, au) in aus.iter().enumerate() {
        assert!(!au.data.is_empty(), "AU {i} empty");
    }
    aus
}

/// HEVC Main10 through the compute CSC.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device with a 10-bit profile"]
fn vulkan_smoke_10bit() {
    dump_smoke(&run_smoke_10bit(Codec::H265, false), "10bit.h265");
}

/// AV1 at 10 bits.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_av1 device with a 10-bit profile, and ffmpeg"]
fn vulkan_smoke_10bit_av1() {
    let aus = run_smoke_10bit(Codec::Av1, false);
    dump_smoke(&aus, "10bit.obu");
    dav1d_shows_every_picture(&aus);
}

/// HDR with no host CSC: EFC does BT.2020 conversion.
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion with the BT.2020 model at 10-bit"]
fn vulkan_smoke_rgb_10bit() {
    dump_smoke(&run_smoke_10bit(Codec::H265, true), "rgb.10bit.h265");
}

/// 10-bit SDR twin of [`run_smoke_10bit`]: a Main10 / AV1-10 session fed an 8-bit BGRA capture
/// (`bit_depth == 10`, HDR off) — `rgb2yuv10_709.comp` widens 8→10 under BT.709.
fn run_smoke_10bit_sdr(codec: Codec) -> Vec<crate::EncodedFrame> {
    let env_dim = |k: &str, d: u32| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (w, h) = (env_dim("PF_SMOKE_W", 256), env_dim("PF_SMOKE_H", 256));
    // ten_bit + SDR: an 8-bit capture at depth 10. No RGB-direct forces the compute CSC (the
    // 709 10-bit shader), the path a cursor-blending session opens on.
    let mut enc = open_10bit(codec, w, h, false, false);
    let colors = [
        [40u8, 40, 200, 255],
        [40, 200, 40, 255],
        [200, 40, 40, 255],
        [200, 200, 40, 255],
        [40, 200, 200, 255],
        [200, 40, 200, 255],
        [120, 200, 80, 255],
        [80, 120, 200, 255],
    ];
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    for (i, c) in colors.iter().enumerate() {
        enc.submit_indexed(&cpu_frame(w, h, i as u64 * 16_666_667, *c), i as u32)
            .expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), colors.len(), "one AU per submitted frame");
    assert!(aus[0].keyframe, "frame 0 must be IDR");
    aus
}

/// HEVC Main10 SDR through the compute CSC (BT.709 at ten bits).
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device with a 10-bit profile"]
fn vulkan_smoke_10bit_sdr() {
    dump_smoke(&run_smoke_10bit_sdr(Codec::H265), "10bit.sdr.h265");
}

/// AV1 10-bit SDR. On AMD/Intel only Vulkan Video encodes AV1; the native VAAPI encoder does not.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_av1 device with a 10-bit profile, and ffmpeg"]
fn vulkan_smoke_10bit_sdr_av1() {
    let aus = run_smoke_10bit_sdr(Codec::Av1);
    dump_smoke(&aus, "10bit.sdr.obu");
    dav1d_shows_every_picture(&aus);
}

/// A cursor-blend session leaves the CSC for EFC once no cursor reaches it and returns on
/// the first visible one; every frame comes back, with an IDR at each move.
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_encode_cursor_switch_follows_the_cursor() {
    cursor_switch_follows_the_cursor(Codec::H265);
}

/// AV1 twin of [`vulkan_encode_cursor_switch_follows_the_cursor`].
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_encode_cursor_switch_follows_the_cursor_av1() {
    cursor_switch_follows_the_cursor(Codec::Av1);
}

fn cursor_switch_follows_the_cursor(codec: Codec) {
    use std::time::{Duration, Instant};
    // Within every VCN's size limits, and whole 64x16 blocks.
    let (w, h) = (640, 384);
    let mut enc = VulkanVideoEncoder::open(
        &crate::vk_util::box_node(),
        codec,
        PixelFormat::Bgrx,
        w,
        h,
        60,
        10_000_000,
        true,
        8,
        false,
        true,
        1,
        false,
        &Knobs::from_env(),
    )
    .expect("open");
    assert!(enc.rgb.is_none(), "a blend session opens on the CSC");
    if !enc.cursor_switch {
        cannot_run(EFC, codec, "the session has no EFC to switch to");
    }
    let mut pts = 0;
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    // The frames that must be IDRs: the first, and the first on each session.
    let mut idrs = Vec::new();
    let mut submit = |enc: &mut VulkanVideoEncoder, cursor: bool| {
        let mut f = cpu_frame(w, h, pts, [40, (pts * 16) as u8, 200, 255]);
        f.cursor = cursor.then(|| pf_frame::CursorOverlay {
            x: 10,
            y: 10,
            w: 8,
            h: 8,
            rgba: std::sync::Arc::new(vec![255; 8 * 8 * 4]),
            serial: 1,
            hot_x: 0,
            hot_y: 0,
            visible: true,
        });
        let on_efc = enc.rgb.is_some();
        enc.submit(&f).expect("submit");
        idrs.push(pts == 0 || enc.rgb.is_some() != on_efc);
        pts += 1;
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    };
    let calm = |enc: &mut VulkanVideoEncoder| {
        enc.cursorless_since = Some(Instant::now() - super::switch::EFC_AFTER_CURSORLESS);
    };
    submit(&mut enc, false);
    calm(&mut enc);
    // The stream stays on the CSC while the EFC session builds beside it.
    let t0 = Instant::now();
    while enc.rgb.is_none() && t0.elapsed() < Duration::from_secs(10) {
        submit(&mut enc, false);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        enc.rgb.is_some(),
        "no cursor for the hysteresis window: EFC"
    );
    submit(&mut enc, false);
    submit(&mut enc, true);
    assert!(
        enc.rgb.is_none(),
        "the first visible cursor finds a CSC session ready"
    );
    submit(&mut enc, true);
    submit(&mut enc, false);
    assert!(enc.rgb.is_none(), "a cursor that just hid moves nothing");
    calm(&mut enc);
    submit(&mut enc, false);
    assert!(enc.rgb.is_some(), "the kept EFC session takes over at once");
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    let keyframes: Vec<bool> = aus.iter().map(|a| a.keyframe).collect();
    assert_eq!(
        keyframes, idrs,
        "an IDR opens each session, and nothing else"
    );
    enc.wedged = true;
    assert!(enc.reset(), "a fresh device opens beside the wedged one");
    assert!(
        enc.rgb.is_none() && enc.cursor_switch,
        "a replaced device starts on the CSC and may switch again"
    );
}

/// 24-bpp CPU session via `normalize_cpu_rgb`. Frames alternate Rgb/Bgr (staging re-key).
fn run_smoke_cpu24(rgb_direct: bool) -> Vec<crate::EncodedFrame> {
    let env_dim = |k: &str, d: u32| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (w, h) = (env_dim("PF_SMOKE_W", 256), env_dim("PF_SMOKE_H", 256));
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, rgb_direct).expect("open");
    check_efc(&enc, rgb_direct);
    let colors: [[u8; 3]; 4] = [[200, 40, 40], [40, 200, 40], [40, 40, 200], [200, 200, 40]];
    let mut aus: Vec<crate::EncodedFrame> = Vec::new();
    for i in 0..8usize {
        let fmt = if i % 2 == 0 {
            PixelFormat::Rgb
        } else {
            PixelFormat::Bgr
        };
        let frame = cpu_frame_24(w, h, i as u64 * 16_666_667, colors[i / 2], fmt);
        enc.submit_indexed(&frame, i as u32).expect("submit 24-bpp");
        while let Some(au) = enc.poll().expect("poll") {
            aus.push(au);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        aus.push(au);
    }
    assert_eq!(aus.len(), 8, "one AU per 24-bpp frame");
    assert!(aus[0].keyframe, "frame 0 must be IDR");
    aus
}

/// 24-bpp CPU frames through the CSC path.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device (run on the RADV host, not the build box)"]
fn vulkan_smoke_cpu_rgb24() {
    let aus = run_smoke_cpu24(false);
    if let Ok(home) = std::env::var("HOME") {
        let full: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
        let p = format!("{home}/vkenc-host-smoke-cpu24.h265");
        let _ = std::fs::write(&p, &full);
        eprintln!("vulkan_smoke_cpu_rgb24: wrote {p} ({} bytes)", full.len());
    }
}

/// 24-bpp RGB-direct twin: expanded RGBA/BGRA is the encode source.
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion (RADV >= Mesa 26.0 on EFC hardware)"]
fn vulkan_smoke_rgb_cpu24() {
    let aus = run_smoke_cpu24(true);
    if let Ok(home) = std::env::var("HOME") {
        let full: Vec<u8> = aus.iter().flat_map(|a| a.data.iter().copied()).collect();
        let p = format!("{home}/vkenc-host-smoke-rgb-cpu24.h265");
        let _ = std::fs::write(&p, &full);
        eprintln!("vulkan_smoke_rgb_cpu24: wrote {p} ({} bytes)", full.len());
    }
}

/// CSC refuses a source that doesn't match the session mode (clamped texelFetch would
/// silently crop/pad). Pins refusal in both directions, and that a refused submit does not
/// wedge the session (bail is after frame-type bookkeeping).
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device; meaningful only under validation layers"]
fn vulkan_csc_refuses_a_mismatched_source() {
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, 512, 512, 60, 10_000_000, false).expect("open");
    enc.submit_indexed(&cpu_frame(512, 512, 0, [40, 40, 200, 255]), 0)
        .expect("well-sized baseline");
    while enc.poll().expect("poll").is_some() {}
    // Guard is equality on render size, not a ceiling.
    let e = enc
        .submit_indexed(&cpu_frame(128, 128, 16_666_667, [200, 40, 40, 255]), 1)
        .expect_err("smaller source must refuse");
    assert!(e.to_string().contains("mismatched"), "{e:#}");
    let e = enc
        .submit_indexed(&cpu_frame(640, 640, 33_333_334, [200, 40, 40, 255]), 2)
        .expect_err("larger source must refuse");
    assert!(e.to_string().contains("mismatched"), "{e:#}");
    let mut got_au = false;
    for i in 3..11u64 {
        enc.submit_indexed(
            &cpu_frame(512, 512, i * 16_666_667, [40, 200, 40, 255]),
            i as u32,
        )
        .expect("well-sized after refusal");
        while let Ok(Some(_)) = enc.poll() {
            got_au = true;
        }
    }
    assert!(got_au, "no AU after the refused submits — session wedged");
    eprintln!("done — under validation layers this run must report ZERO VUID errors");
}

/// A joiner's reframe on an EFC-capable device: the session reopens on the CSC, and the
/// decoded picture is the crop's red and white halves with none of the blue beside it or
/// the green above and below.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device and ffmpeg"]
fn vulkan_reframe_crops_and_scales() {
    let (w, h) = (256u32, 144u32);
    let (sw, sh) = (768u32, 432u32);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, true).expect("open");
    assert!(enc.caps().crops_input && enc.caps().downscales_input);
    enc.set_input_crop([128, 72, 512, 288]).expect("reframe");
    assert!(enc.rgb.is_none(), "the reframe runs on the CSC path");
    // BGRX: green rows outside the crop, blue columns beside it, red then white inside.
    let mut px = vec![0u8; (sw * sh * 4) as usize];
    for y in 0..sh {
        for x in 0..sw {
            let c: [u8; 4] = if !(72..360).contains(&y) {
                [40, 200, 40, 255]
            } else if !(128..640).contains(&x) {
                [200, 40, 40, 255]
            } else if x < 384 {
                [40, 40, 200, 255]
            } else {
                [235, 235, 235, 255]
            };
            let i = ((y * sw + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    let mut stream = Vec::new();
    for i in 0..4u64 {
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: sw,
            height: sh,
            pts_ns: i * 16_666_667,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(px.clone()),
            cursor: None,
        };
        enc.submit_indexed(&frame, i as u32).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        stream.extend_from_slice(&au.data);
    }
    let out = decode_first(&stream, "vkenc-reframe.h265", "rgb24");
    assert_eq!(out.len(), (w * h * 3) as usize, "decoded size");
    let at = |x: u32, y: u32| {
        let i = ((y * w + x) * 3) as usize;
        [out[i], out[i + 1], out[i + 2]]
    };
    let near = |got: [u8; 3], want: [u8; 3], what: &str| {
        assert!(
            got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 40),
            "{what}: got {got:?}, want {want:?}"
        );
    };
    near(at(3, h / 2), [200, 40, 40], "left edge is the crop's red");
    near(
        at(w - 4, h / 2),
        [235, 235, 235],
        "right edge is the crop's white",
    );
    near(at(w / 4, 2), [200, 40, 40], "top edge has no green");
    near(
        at(w * 3 / 4, h - 3),
        [235, 235, 235],
        "bottom edge has no green",
    );
}

/// 1080 rows sit off VCN4's 64×16 AV1 grid. A stream whose header disagrees with the coded
/// size desyncs in the bottom superblock row, so that row must match the source as well as
/// the top one does. `rgb` encodes on the EFC, else on the CSC.
fn av1_1080_bottom_row_decodes_clean(rgb: bool) {
    let (w, h, frames) = (1920u32, 1080u32, 12u32);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::Av1, w, h, 60, 20_000_000, rgb).expect("open");
    check_efc(&enc, rgb);
    let mut stream = Vec::new();
    for i in 0..frames {
        let frame = cpu_frame_scroll(w, h, u64::from(i) * 16_666_667, i);
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        stream.extend_from_slice(&au.data);
    }
    let path = std::env::temp_dir().join(format!("vkenc-1080-rgb-{rgb}.obu"));
    std::fs::write(&path, &stream).expect("write the stream");
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "obu", "-i"])
        .arg(&path)
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .expect("run ffmpeg");
    // ffmpeg keeps the coded rows (render_size becomes the aspect ratio).
    let rows = out.stdout.len() / (frames * w * 3) as usize;
    assert!(
        rows >= h as usize,
        "decoded {} bytes: {}",
        out.stdout.len(),
        String::from_utf8_lossy(&out.stderr)
    );
    let last = &out.stdout[(frames - 1) as usize * rows * w as usize * 3..];
    let src = crate::smoke_pattern::scroll_pattern(w as usize, h as usize, frames as usize - 1);
    let mae = |y0: u32, y1: u32| {
        let mut sum = 0u64;
        for y in y0..y1 {
            for x in 0..w {
                let (d, s) = (((y * w + x) * 3) as usize, ((y * w + x) * 4) as usize);
                for (c, k) in [(0, 2), (1, 1), (2, 0)] {
                    sum += u64::from(last[d + c].abs_diff(src[s + k]));
                }
            }
        }
        sum as f64 / f64::from((y1 - y0) * w * 3)
    };
    let (top, bottom) = (mae(0, 64), mae(h - 56, h));
    eprintln!("rgb={rgb}: rows={rows} top MAE {top:.1}, bottom MAE {bottom:.1}");
    assert!(
        bottom <= 2.0 * top + 8.0,
        "rgb={rgb}: the bottom superblock row decodes as garbage \
         (MAE {bottom:.1} vs {top:.1} at the top)"
    );
}

/// The CSC's 1080-row AV1 stream.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_av1 device and ffmpeg"]
fn vulkan_av1_1080_bottom_row_decodes_clean() {
    av1_1080_bottom_row_decodes_clean(false);
}

/// EFC twin of [`vulkan_av1_1080_bottom_row_decodes_clean`].
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion on an AV1 encode device, and ffmpeg"]
fn vulkan_av1_1080_bottom_row_decodes_clean_rgb() {
    av1_1080_bottom_row_decodes_clean(true);
}

/// White decodes to the session's range: Y' 255 full, 235 studio. `rgb` encodes on the EFC; a
/// blend session takes the CSC.
fn white_lands_at_the_session_range(rgb: bool) {
    let (w, h) = (256u32, 256u32);
    for full_range in [true, false] {
        let mut enc = VulkanVideoEncoder::open(
            &crate::vk_util::box_node(),
            Codec::H265,
            PixelFormat::Bgrx,
            w,
            h,
            60,
            10_000_000,
            !rgb,
            8,
            false,
            full_range,
            smoke_slices(),
            false,
            &Knobs::from_env(),
        )
        .expect("open");
        check_efc(&enc, rgb);
        let mut stream = Vec::new();
        for i in 0..2u32 {
            let frame = cpu_frame(w, h, u64::from(i) * 16_666_667, [255, 255, 255, 255]);
            enc.submit_indexed(&frame, i).expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                stream.extend_from_slice(&au.data);
            }
        }
        enc.flush().expect("flush");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
        // Same pixel format out as in: ffmpeg copies the codes, no range conversion.
        let name = format!("vkenc-range-rgb-{rgb}.h265");
        let out = decode_first(&stream, &name, "yuv420p");
        assert_eq!(out.len(), (w * h * 3 / 2) as usize);
        let y = out[(h / 2 * w + w / 2) as usize];
        let want = if full_range { 255 } else { 235 };
        assert!(
            y.abs_diff(want) <= 3,
            "full={full_range} rgb={rgb}: white Y' {y}, want {want}"
        );
    }
}

/// White through the CSC.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device and ffmpeg"]
fn vulkan_white_lands_at_the_session_range() {
    white_lands_at_the_session_range(false);
}

/// EFC twin of [`vulkan_white_lands_at_the_session_range`].
#[test]
#[ignore = "needs VK_VALVE_video_encode_rgb_conversion on an HEVC encode device, and ffmpeg"]
fn vulkan_white_lands_at_the_session_range_rgb() {
    white_lands_at_the_session_range(true);
}

/// Mid-stream [`Encoder::reset`] must not change what `vkCmdBeginVideoCodingKHR` declares.
/// `reset()` re-arms `first_frame` without rebuilding the session, so CBR is still current
/// — declaration keys on `rc_installed`. Also stages `reconfigure_bitrate` before the reset
/// (pending rate survives; begin must still declare the old rate — VUID-...-08254).
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device; meaningful only under validation layers"]
fn vulkan_reset_keeps_the_declared_rate_control_state() {
    let (w, h) = (256u32, 256u32);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, false).expect("open");
    eprintln!("phase 1: 4 frames (installs CBR on frame 0)");
    for i in 0..4u64 {
        enc.submit_indexed(
            &cpu_frame(w, h, i * 16_666_667, [40, 40, 200, 255]),
            i as u32,
        )
        .expect("submit");
        while enc.poll().expect("poll").is_some() {}
    }
    eprintln!("phase 2: reconfigure_bitrate() then reset() — the 08254 coincidence");
    // Pending rate must survive reset; next begin must still declare the OLD rate.
    assert!(enc.reconfigure_bitrate(20_000_000), "retarget should stage");
    assert!(enc.reset(), "reset should succeed");
    eprintln!("phase 3: 4 more frames — first one re-declares the OLD rate, installs the NEW");
    for i in 4..8u64 {
        enc.submit_indexed(
            &cpu_frame(w, h, i * 16_666_667, [200, 40, 40, 255]),
            i as u32,
        )
        .expect("submit after reset");
        while enc.poll().expect("poll").is_some() {}
    }
    eprintln!("done — under validation layers this run must report ZERO VUID errors");
}

/// A wedged device is left to a thread and the session goes on: the next frame is an IDR on a
/// fresh device, on the wire index the host counts. The wedge is set by hand, so this runs on a
/// healthy card.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device (run on the RADV host, not the build box)"]
fn vulkan_reset_replaces_a_wedged_device() {
    let (w, h) = (256u32, 256u32);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, false).expect("open");
    let frame = |i: u32| cpu_frame(w, h, u64::from(i) * 16_666_667, [40, 40, 200, 255]);
    for i in 0..3 {
        enc.submit_indexed(&frame(i), i).expect("submit");
        enc.poll().expect("poll").expect("one AU per frame");
    }
    enc.submit_indexed(&frame(3), 3).expect("submit");
    let old = enc.device.handle();
    enc.wedged = true;
    assert!(enc.reset(), "a fresh device opens beside the wedged one");
    assert!(!enc.wedged && enc.device.handle() != old);
    for i in 4..8 {
        enc.submit_indexed(&frame(i), i)
            .expect("submit after reset");
        let au = enc.poll().expect("poll").expect("one AU per frame");
        assert_eq!(au.keyframe, i == 4, "frame {i}");
    }
}

/// A cropping session keeps its crop across a replaced device.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device (run on the RADV host, not the build box)"]
fn vulkan_reset_keeps_the_crop() {
    let (w, h) = (256u32, 256u32);
    let crop = [64, 64, 512, 512];
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, w, h, 60, 10_000_000, false).expect("open");
    enc.set_input_crop(crop).expect("reframe");
    let encode = |enc: &mut VulkanVideoEncoder, i: u32| {
        let frame = cpu_frame(768, 768, u64::from(i) * 16_666_667, [40, 40, 200, 255]);
        enc.submit_indexed(&frame, i).expect("submit");
        enc.poll().expect("poll").expect("one AU per frame")
    };
    encode(&mut enc, 0);
    enc.wedged = true;
    assert!(enc.reset(), "a fresh device opens beside the wedged one");
    assert_eq!(enc.reframe.as_ref().map(|r| r.crop), Some(crop));
    assert!(encode(&mut enc, 1).keyframe);
    assert!(!encode(&mut enc, 2).keyframe);
}

/// A stall warns once a second; the window reports its maxima, then starts over.
#[test]
fn phase_stats_warn_once_a_second_then_report_the_window() {
    use std::time::{Duration, Instant};
    let mut p = PhaseStats::default();
    let t = Instant::now();
    assert!(
        !p.note(PHASE_WAIT, Duration::from_millis(8), t),
        "a healthy phase never warns"
    );
    assert!(p.note(PHASE_WAIT, PHASE_SPIKE, t), "the first stall warns");
    assert!(
        !p.note(
            PHASE_IMPORT,
            Duration::from_millis(400),
            t + Duration::from_millis(500)
        ),
        "a stall inside the same second is folded in silently"
    );
    assert!(
        p.note(PHASE_WAIT, PHASE_SPIKE, t + PHASE_SPIKE_EVERY),
        "the next second warns again"
    );
    assert!(
        p.report(t + Duration::from_secs(1)).is_none(),
        "no report before the window ends"
    );
    let w = p
        .report(t + PHASE_REPORT_EVERY)
        .expect("the window reports");
    assert_eq!(
        (w.max_us[PHASE_WAIT], w.max_us[PHASE_IMPORT]),
        (100_000, 400_000)
    );
    assert_eq!(p.max_us, [0; 4], "the next window starts empty");
}

/// Hardware: a LINEAR packed-RGB dmabuf whose row is off any driver's pitch alignment goes
/// through the compute CSC unsheared. NVIDIA reads it as an image at a pitch rounded up to 32
/// bytes; there the CSC reads the buffer's words. RADV refuses to import such a row.
#[test]
#[ignore = "needs an NVIDIA GPU whose driver encodes HEVC through Vulkan, and ffmpeg"]
fn vulkan_csc_reads_a_linear_source_at_its_stride() {
    let gpu = pf_gpu::session::box_gpu().expect("a GPU");
    if gpu.info.vendor_id != pf_gpu::VENDOR_NVIDIA {
        cannot_run("an NVIDIA GPU", Codec::H265, &gpu.info.name);
    }
    let buf = LinearDmabuf::new(&edge_frame(ODD_W, ODD_H, ODD_W * 4));
    let mut enc = VulkanVideoEncoder::open_opts(Codec::H265, ODD_W, ODD_H, 60, 40_000_000, false)
        .expect("open");
    let mut stream = Vec::new();
    for i in 0..3 {
        let frame = buf.frame(PixelFormat::Bgrx, b"XR24", ODD_W, ODD_H, ODD_W * 4, i);
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        stream.extend_from_slice(&au.data);
    }
    assert_edge_is_straight(&stream, "vulkan-csc-linear.h265", ODD_W, ODD_H);
}

/// Hardware: pipelined, a slot's fence rings the loop's AU wake and rings alone bring back
/// every AU still on the GPU; a sync submit never rings; a drop with fences armed joins the
/// waiter first. Under the validation layer this is the check that the waiter and the encode
/// thread never hold a fence together.
#[test]
#[ignore = "needs a real VK_KHR_video_encode_h265 device (run on the RADV host, not the build box)"]
fn vulkan_pipelined_fence_rings_the_au_wake() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    const FRAMES: u32 = 240;
    const W: u32 = 1920;
    const H: u32 = 1080;
    fn drain(enc: &mut VulkanVideoEncoder) -> u32 {
        let mut aus = 0;
        while enc.poll().expect("poll").is_some() {
            aus += 1;
        }
        aus
    }
    let period = Duration::from_secs(1) / 120;
    let frame = |i: u32| cpu_frame_scroll(W, H, u64::from(i) * 8_333_333, i);
    let mut enc =
        VulkanVideoEncoder::open_opts(Codec::H265, W, H, 120, 20_000_000, false).expect("open");
    let (ring, rung) = mpsc::channel();
    enc.set_au_wake(Some(std::sync::Arc::new(move || {
        let _ = ring.send(());
    })));

    for i in 0..3 {
        enc.submit_indexed(&frame(i), i).expect("sync submit");
        assert_eq!(drain(&mut enc), 1, "sync: the AU follows its submit");
    }
    assert!(rung.try_recv().is_err(), "a sync submit rang the wake");

    assert!(enc.set_pipelined(true), "pipelined retrieve refused");
    let (mut aus, mut rings, mut by_ring) = (0u32, 0u32, 0u32);
    for i in 3..3 + FRAMES {
        let next = frame(i);
        let tick = Instant::now();
        enc.submit_indexed(&next, i).expect("pipelined submit");
        // The loop polls after its submit, then waits out the tick: a ring ends that early.
        aus += drain(&mut enc);
        while rung
            .recv_timeout(period.saturating_sub(tick.elapsed()))
            .is_ok()
        {
            rings += 1;
            let got = drain(&mut enc);
            by_ring += got;
            aus += got;
        }
    }
    // Nothing submits any more, so only a ring can bring an AU back.
    while aus < FRAMES {
        rung.recv_timeout(Duration::from_secs(2))
            .expect("a ring for an AU still on the GPU");
        rings += 1;
        let got = drain(&mut enc);
        by_ring += got;
        aus += got;
    }
    println!("vulkan pipelined wake: {FRAMES} AUs, {rings} rings, {by_ring} AUs taken on a ring");
    assert_eq!(aus, FRAMES, "one AU per pipelined frame");
    assert!(rings <= FRAMES, "{rings} rings for {FRAMES} fences");

    // Back to sync: nothing arms a fence, so nothing rings.
    assert!(!enc.set_pipelined(false));
    std::thread::sleep(Duration::from_millis(100));
    while rung.try_recv().is_ok() {}
    for i in 3 + FRAMES..6 + FRAMES {
        enc.submit_indexed(&frame(i), i).expect("sync submit");
        assert_eq!(drain(&mut enc), 1, "sync: the AU follows its submit");
    }
    assert!(
        rung.recv_timeout(Duration::from_millis(100)).is_err(),
        "a sync submit rang the wake"
    );

    assert!(enc.set_pipelined(true));
    for i in 6 + FRAMES..8 + FRAMES {
        enc.submit_indexed(&frame(i), i).expect("pipelined submit");
    }
    drop(enc);
}

#[path = "vk_h264_tests.rs"]
mod h264;

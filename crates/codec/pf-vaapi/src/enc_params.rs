//! One description of the stream, two consumers.
//!
//! Both radeonsi and iHD report `VAConfigAttribEncPackedHeaders`, which means the
//! *app* writes the SPS, the PPS and every slice header — the driver will not. So
//! the same session facts have to reach two places: the packed-header bytes a
//! decoder reads, and [`VaEncSequenceParameterBufferH264`] which tells the driver
//! how to encode.
//!
//! Describing them separately is how they drift, and a drifted pair is a stream whose
//! header says one thing and whose macroblocks say another. [`SessionParams`] is the
//! single description; the SPS, the PPS and the VA buffer are all derived from it.

use std::rc::Rc;

use cros_codecs::codec::h264::nalu_writer::NaluWriter;
use cros_codecs::codec::h264::nalu_writer::NaluWriterResult;
use cros_codecs::codec::h264::parser::Level;
use cros_codecs::codec::h264::parser::NaluType;
use cros_codecs::codec::h264::parser::Pps;
use cros_codecs::codec::h264::parser::PpsBuilder;
use cros_codecs::codec::h264::parser::Profile;
use cros_codecs::codec::h264::parser::Sps;
use cros_codecs::codec::h264::parser::SpsBuilder;
use cros_codecs::codec::h264::synthesizer::Synthesizer;

use crate::enc_h264::VaEncMiscParameterFrameRate;
use crate::enc_h264::VaEncMiscParameterHrd;
use crate::enc_h264::VaEncMiscParameterRateControl;
use crate::enc_h264::VaEncSequenceParameterBufferH264;

/// A macroblock is 16×16; the H.264 VA buffers count dimensions in them.
const MB: u32 = 16;

/// Frames an H.264 DPB holds for the kept pair: pin, candidate, the last picture, the one
/// in coding, and the gap placeholder.
pub const H264_MIN_DPB_FRAMES: u64 = 5;

/// The H.264 level (Table A-1) a stream states, and how many reference slots its pool holds beside
/// the gap placeholder, 8 at most. It is the smallest from 4.1 to `highest`, a `level_idc`, that
/// holds the coded size, the macroblock rate and [`H264_MIN_DPB_FRAMES`]: a decoder sizes its
/// pool and its throughput from the level, or refuses one above its own.
///
/// The bitrate is no part of the choice, for [`hevc_level`]'s reason. A stream that no level up to
/// `highest` holds states `highest`.
pub fn h264_level(width: u32, height: u32, fps_num: u32, fps_den: u32, highest: u8) -> (Level, u8) {
    // MaxFS, MaxMBPS, MaxDpbMbs.
    const LEVELS: [(Level, u64, u64, u64); 8] = [
        (Level::L4_1, 8_192, 245_760, 32_768),
        (Level::L4_2, 8_704, 522_240, 34_816),
        (Level::L5, 22_080, 589_824, 110_400),
        (Level::L5_1, 36_864, 983_040, 184_320),
        (Level::L5_2, 36_864, 2_073_600, 184_320),
        (Level::L6, 139_264, 4_177_920, 696_320),
        (Level::L6_1, 139_264, 8_355_840, 696_320),
        (Level::L6_2, 139_264, 16_711_680, 696_320),
    ];
    let mbs = u64::from(width.div_ceil(MB)) * u64::from(height.div_ceil(MB));
    let rate = mbs * u64::from(fps_num) / u64::from(fps_den.max(1));
    let within = LEVELS.partition_point(|l| l.0 as u8 <= highest).max(1);
    let holds =
        |l: &&(Level, u64, u64, u64)| mbs <= l.1 && rate <= l.2 && l.3 / mbs >= H264_MIN_DPB_FRAMES;
    let &(level, _, _, pool) = LEVELS[..within]
        .iter()
        .find(holds)
        .unwrap_or(&LEVELS[within - 1]);
    let frames = (pool / mbs).min(16) as u8;
    (level, frames.saturating_sub(1).clamp(1, 8))
}

/// The pool an HEVC level is picked for, in pictures. The Vulkan encoder keeps the same number,
/// so both encoders state one level for one session.
pub const HEVC_DPB_PICTURES: u32 = 8;

/// The HEVC level (Tables A.8 and A.9) a Main tier stream states, as `general_level_idc`, and
/// `MaxDpbSize`, the pictures of this size its pool holds. It is the smallest from 4.0 to 6.0
/// that holds the coded size, the frame rate and `pictures`: a decoder may size its pool from
/// the level or refuse one above its own.
///
/// No level holds 8 pictures of an 8K stream, so that stream takes the smallest level that holds
/// the rest. The bitrate is no part of the choice: decoders do not enforce the level's limit on
/// it, and a higher level is one that fewer of them accept. A stream past 6.0's frame rate
/// states 6.0 for the same reason.
pub fn hevc_level(width: u32, height: u32, fps_num: u32, fps_den: u32, pictures: u32) -> (u8, u8) {
    // general_level_idc, MaxLumaPs, MaxLumaSr.
    const LEVELS: [(u8, u64, u64); 6] = [
        (120, 2_228_224, 66_846_720),
        (123, 2_228_224, 133_693_440),
        (150, 8_912_896, 267_386_880),
        (153, 8_912_896, 534_773_760),
        (156, 8_912_896, 1_069_547_520),
        (180, 35_651_584, 1_069_547_520),
    ];
    let luma = u64::from(width) * u64::from(height);
    let rate = luma * u64::from(fps_num) / u64::from(fps_den.max(1));
    // A.4.2.
    let pool = |max: u64| match luma {
        n if n <= max / 4 => 16,
        n if n <= max / 2 => 12,
        n if n <= max / 4 * 3 => 8,
        _ => 6,
    };
    // No side is longer than the square root of eight times `MaxLumaPs`.
    let side = u64::from(width.max(height));
    let fits = |l: &&(u8, u64, u64)| luma <= l.1 && rate <= l.2 && side * side <= 8 * l.1;
    let &(level, max, _) = LEVELS
        .iter()
        .find(|l| fits(l) && pictures <= u32::from(pool(l.1)))
        .or_else(|| LEVELS.iter().find(fits))
        .unwrap_or(&LEVELS[5]);
    (level, pool(max))
}

/// What a session is. Everything below is derived from this and nothing else.
#[derive(Clone, Copy, Debug)]
pub struct SessionParams {
    pub width: u32,
    pub height: u32,
    /// Frames per second, as a rational so 59.94 survives.
    pub fps_num: u32,
    pub fps_den: u32,
    pub bitrate_bps: u32,
    /// Long-term slots the session keeps — how far back a recovery anchor can be.
    /// The SPS declares one more: the room a decoder needs for the short-term
    /// placeholder it makes for a lost picture (8.2.5.3), or the recovery it was
    /// kept for fails to store. One slot is a client that holds one reference: that
    /// is all the SPS declares, and the H.264 reference is the short-term one before.
    pub slots: u8,
    /// The reorder bound this stream actually uses. Zero for the low-delay P-only
    /// shape every punktfunk host emits.
    pub max_num_reorder_frames: u32,
    pub initial_qp: u8,
    /// VBV depth in frames of bits. One holds picture size roughly constant and
    /// takes motion as a QP dip. Filled from `PUNKTFUNK_VBV_FRAMES`.
    pub vbv_frames: f32,
    /// The range the VPP writes and the VUI states, either codec; `false` is studio.
    pub full_range: bool,
    /// Slices per picture the client asks for. [`crate::slices::cut_slices`] fits it to the
    /// driver.
    pub slices: u32,
}

impl SessionParams {
    /// Width in macroblocks, rounded up — the coded size, before cropping.
    pub fn width_in_mbs(&self) -> u16 {
        self.width.div_ceil(MB) as u16
    }

    /// Height in macroblocks, rounded up.
    pub fn height_in_mbs(&self) -> u16 {
        self.height.div_ceil(MB) as u16
    }

    /// Macroblocks in a picture, over all its slices.
    pub fn mbs_per_picture(&self) -> u32 {
        u32::from(self.width_in_mbs()) * u32::from(self.height_in_mbs())
    }

    /// The SPS this session codes against.
    ///
    /// `bitstream_restriction` is the point of packing our own: it states the
    /// reorder bound, so a client outputs on it instead of holding pictures until
    /// the DPB fills. AMF (SDK 1.5.3) and Media Foundation (SDK 10.0.26100) have no API for it.
    pub fn sps(&self) -> Rc<Sps> {
        let mut sps = SpsBuilder::new()
            .seq_parameter_set_id(0)
            .profile_idc(Profile::High)
            .level_idc(self.h264_level())
            .chroma_format_idc(1)
            .bit_depth_luma(8)
            .bit_depth_chroma(8)
            .max_num_ref_frames(self.slots + u8::from(self.slots > 1))
            .frame_mbs_only_flag(true)
            .direct_8x8_inference_flag(true)
            // Type 2 is display order == decode order, which is what a P-only
            // low-delay stream is. It also costs no per-slice POC syntax.
            .pic_order_cnt_type(2)
            .log2_max_frame_num_minus4(4)
            // Takes the VISIBLE size and derives the crop itself, in the right units —
            // `frame_crop_offsets` is (top, bottom, left, right) and easy to transpose.
            // Must follow `chroma_format_idc` and `frame_mbs_only_flag`, which set the
            // crop unit it divides by.
            .resolution(self.width, self.height)
            .timing_info(self.fps_den, self.fps_num * 2, true)
            .bitstream_restriction(self.max_num_reorder_frames)
            .build();
        // The colour a decoder sizes its matrix from: BT.709 at the range the VPP writes. Left
        // untagged, swscale reads any stream as 601, and a client that trusts the SPS would
        // too. The builder has no setter; the Rc is still ours.
        let vui = &mut Rc::get_mut(&mut sps)
            .expect("fresh from build, unshared")
            .vui_parameters;
        vui.video_signal_type_present_flag = true;
        vui.video_format = 5;
        vui.video_full_range_flag = self.full_range;
        vui.colour_description_present_flag = true;
        vui.colour_primaries = 1;
        vui.transfer_characteristics = 1;
        vui.matrix_coefficients = 1;
        sps
    }

    /// The level [`h264_level`] picks: 5.0 for 1080p60, 5.1 for 4K30, 5.2 for 4K60, 6.0 for
    /// 4K120.
    pub fn h264_level(&self) -> Level {
        self.h264_row().0
    }

    /// The most slots this level's DPB holds beside the gap placeholder: 8 at 1080p and 1440p,
    /// 4 at 4K60. The kept pair sits in this ring, so it is the anchor's reach.
    pub fn h264_max_slots(&self) -> u8 {
        self.h264_row().1
    }

    fn h264_row(&self) -> (Level, u8) {
        let highest = Level::L6_2 as u8;
        h264_level(self.width, self.height, self.fps_num, self.fps_den, highest)
    }

    /// The level [`hevc_level`] picks: 5.0 for 1080p60 and 1440p60, 5.1 for 1440p120, 6.0
    /// for 4K60 and above.
    pub fn hevc_level_idc(&self) -> u8 {
        self.hevc_row().0
    }

    /// The most slots this HEVC level's DPB holds beside the current picture: 11 at
    /// 1440p, 15 at 1080p60 and 4K, 7 at 3440x1440, 5 at 8K. The ceiling is how far back
    /// a recovery anchor can reach.
    pub fn hevc_max_slots(&self) -> u8 {
        self.hevc_row().1 - 1
    }

    /// Read at the 16-sample grid, the largest coded size a driver's blocks give.
    fn hevc_row(&self) -> (u8, u8) {
        hevc_level(
            u32::from(self.width_in_mbs()) * MB,
            u32::from(self.height_in_mbs()) * MB,
            self.fps_num,
            self.fps_den,
            HEVC_DPB_PICTURES,
        )
    }

    /// The PPS: CABAC and the 8x8 transform, as High allows and ffmpeg's VAAPI encoder asks of
    /// every driver.
    ///
    /// The driver encodes by the VA `pic_fields` bits, which [`va_pic_fields`] reads from
    /// this PPS, so the two cannot disagree. `PpsBuilder` sets neither flag; the fields are set
    /// on the fresh `Rc`, as [`Self::sps`] sets the VUI.
    pub fn pps(&self, sps: Rc<Sps>) -> Rc<Pps> {
        let mut pps = PpsBuilder::new(sps)
            .pic_parameter_set_id(0)
            .pic_init_qp(self.initial_qp)
            .deblocking_filter_control_present_flag(true)
            .build();
        let fields = Rc::get_mut(&mut pps).expect("fresh from build, unshared");
        fields.entropy_coding_mode_flag = true;
        fields.transform_8x8_mode_flag = true;
        pps
    }

    /// The rate-control facts, as the three misc buffers the drivers read them from.
    ///
    /// Sent with every picture: both drivers compare against the last and re-plan
    /// on a change, which is what makes a mid-stream `bitrate_bps` step land with
    /// no IDR. Mesa takes the target from here and nowhere else — the sequence
    /// buffer's `bits_per_second` is never read.
    pub fn rate_control(
        &self,
    ) -> (
        VaEncMiscParameterRateControl,
        VaEncMiscParameterHrd,
        VaEncMiscParameterFrameRate,
    ) {
        let fps = self.fps_num as f64 / self.fps_den.max(1) as f64;
        let vbv_bits = (self.bitrate_bps as f64 / fps.max(1.0) * f64::from(self.vbv_frames))
            .clamp(1.0, u32::MAX as f64) as u32;
        let rc = VaEncMiscParameterRateControl {
            bits_per_second: self.bitrate_bps,
            target_percentage: 100,
            window_size: (1000.0 * f64::from(self.vbv_frames) / fps.max(1.0)).ceil() as u32,
            initial_qp: u32::from(self.initial_qp),
            // disable_frame_skip:1 << 1 | disable_bit_stuffing:1 << 2. A skipped
            // frame is a stall on the client; filler is bits the wire pays for.
            rc_flags: 1 << 1 | 1 << 2,
            ..Default::default()
        };
        let hrd = VaEncMiscParameterHrd {
            buffer_size: vbv_bits,
            initial_buffer_fullness: vbv_bits / 4 * 3,
            va_reserved: [0; 4],
        };
        let frame_rate = VaEncMiscParameterFrameRate {
            framerate: self.fps_num & 0xffff | (self.fps_den & 0xffff) << 16,
            framerate_flags: 0,
            va_reserved: [0; 4],
        };
        (rc, hrd, frame_rate)
    }

    /// The same facts in the shape the driver reads.
    ///
    /// Derived from the SPS rather than from `self` a second time: a field that
    /// disagrees with the packed header is a stream whose header and macroblocks
    /// describe different pictures.
    pub fn va_sequence(&self, sps: &Sps) -> VaEncSequenceParameterBufferH264 {
        let mut seq = VaEncSequenceParameterBufferH264 {
            seq_parameter_set_id: sps.seq_parameter_set_id,
            level_idc: sps.level_idc as u8,
            // Infinite GOP: IDRs come from `request_keyframe`, never from a period.
            intra_period: 0,
            intra_idr_period: 0,
            ip_period: 1,
            bits_per_second: self.bitrate_bps,
            max_num_ref_frames: u32::from(sps.max_num_ref_frames),
            picture_width_in_mbs: self.width_in_mbs(),
            picture_height_in_mbs: self.height_in_mbs(),
            bit_depth_luma_minus8: sps.bit_depth_luma_minus8,
            bit_depth_chroma_minus8: sps.bit_depth_chroma_minus8,
            num_units_in_tick: sps.vui_parameters.num_units_in_tick,
            time_scale: sps.vui_parameters.time_scale,
            ..Default::default()
        };
        // seq_fields, low bit first: chroma_format_idc:2, frame_mbs_only:1,
        // mb_adaptive:1, seq_scaling:1, direct_8x8:1, log2_max_frame_num_minus4:4,
        // pic_order_cnt_type:2, log2_max_poc_lsb_minus4:4, delta_poc_always_zero:1.
        seq.seq_fields = u32::from(sps.chroma_format_idc) & 0x3
            | u32::from(sps.frame_mbs_only_flag) << 2
            | u32::from(sps.mb_adaptive_frame_field_flag) << 3
            | u32::from(sps.seq_scaling_matrix_present_flag) << 4
            | u32::from(sps.direct_8x8_inference_flag) << 5
            | (u32::from(sps.log2_max_frame_num_minus4) & 0xf) << 6
            | (u32::from(sps.pic_order_cnt_type) & 0x3) << 10
            | (u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) & 0xf) << 12
            | u32::from(sps.delta_pic_order_always_zero_flag) << 16;
        // vui_fields: aspect_ratio_info:1, timing_info:1, bitstream_restriction:1,
        // log2_max_mv_len_horizontal:5, log2_max_mv_len_vertical:5,
        // fixed_frame_rate:1, low_delay_hrd:1, mvs_over_pic_boundaries:1.
        let vui = &sps.vui_parameters;
        seq.vui_parameters_present_flag = u8::from(sps.vui_parameters_present_flag);
        seq.vui_fields = u32::from(vui.aspect_ratio_info_present_flag)
            | u32::from(vui.timing_info_present_flag) << 1
            | u32::from(vui.bitstream_restriction_flag) << 2
            | (vui.log2_max_mv_length_horizontal & 0x1f) << 3
            | (vui.log2_max_mv_length_vertical & 0x1f) << 8
            | u32::from(vui.fixed_frame_rate_flag) << 13
            | u32::from(vui.low_delay_hrd_flag) << 14
            | u32::from(vui.motion_vectors_over_pic_boundaries_flag) << 15;
        if sps.frame_cropping_flag {
            seq.frame_cropping_flag = 1;
            seq.frame_crop_left_offset = sps.frame_crop_left_offset;
            seq.frame_crop_right_offset = sps.frame_crop_right_offset;
            seq.frame_crop_top_offset = sps.frame_crop_top_offset;
            seq.frame_crop_bottom_offset = sps.frame_crop_bottom_offset;
        }
        seq
    }
}

/// `VAEncPictureParameterBufferH264::pic_fields`, from the PPS the stream carries.
///
/// radeonsi regenerates the PPS from these bits, not from the packed one, so a bit
/// that disagrees with the PPS is a stream whose PPS disagrees with the host's.
/// Every picture here is a reference: a P names its reference by slot ([`PictureSlice`]).
pub fn va_pic_fields(pps: &Pps, is_idr: bool) -> u32 {
    // idr_pic_flag:1 | reference_pic_flag:2 | entropy_coding_mode:1 |
    // weighted_pred:1 | weighted_bipred_idc:2 | constrained_intra_pred:1 |
    // transform_8x8_mode:1 | deblocking_filter_control_present:1 |
    // redundant_pic_cnt_present:1 | pic_order_present:1 | pic_scaling_matrix_present:1
    u32::from(is_idr)
        | 1 << 1
        | u32::from(pps.entropy_coding_mode_flag) << 3
        | u32::from(pps.weighted_pred_flag) << 4
        | (u32::from(pps.weighted_bipred_idc) & 0x3) << 5
        | u32::from(pps.constrained_intra_pred_flag) << 7
        | u32::from(pps.transform_8x8_mode_flag) << 8
        | u32::from(pps.deblocking_filter_control_present_flag) << 9
        | u32::from(pps.redundant_pic_cnt_present_flag) << 10
        | u32::from(pps.bottom_field_pic_order_in_frame_present_flag) << 11
        | u32::from(pps.pic_scaling_matrix_present_flag) << 12
}

/// The two parameter sets a decoder needs before any slice, each as its own
/// annex-B NALU with emulation prevention.
///
/// Returned separately because VAAPI describes them separately: the SPS is the
/// *sequence* packed header and the PPS is the *picture* one, and a single buffer
/// holding both is not a shape the descriptor can name.
///
/// Written on every IDR, not once at open: a client that joins mid-stream, or one
/// that reconnects after a loss, has no earlier bytes to have read.
pub fn packed_parameter_sets(sps: &Sps, pps: &Pps) -> (Vec<u8>, Vec<u8>) {
    let mut packed_sps = Vec::new();
    let mut packed_pps = Vec::new();
    // nal_ref_idc 3: parameter sets are never discardable.
    Synthesizer::<'_, Sps, _>::synthesize(3, sps, &mut packed_sps, true)
        .expect("writing to a Vec cannot fail, and the SPS is ours");
    Synthesizer::<'_, Pps, _>::synthesize(3, pps, &mut packed_pps, true)
        .expect("writing to a Vec cannot fail, and the PPS is ours");
    (packed_sps, packed_pps)
}

/// What one picture's slice header says that the parameter sets do not.
///
/// Every picture is a reference and every reference is long-term, in a slot: the
/// `LongTermFrameIdx` it is marked into. A P picture names its reference by slot,
/// so a recovery anchor stays addressable however many pictures were lost between
/// — `frame_num` arithmetic never enters it. With one slot nothing is addressed: each
/// picture is short-term and the next predicts from it.
#[derive(Clone, Copy, Debug)]
pub struct PictureSlice {
    pub is_idr: bool,
    /// 0 on an IDR, counting up from 1 after it, modulo `MaxFrameNum`.
    pub frame_num: u16,
    /// Consecutive IDRs must differ here, or a decoder takes the second for a
    /// repeat of the first.
    pub idr_pic_id: u16,
    /// The slot this picture takes. An IDR's is always 0: `long_term_reference_flag`
    /// gives it `LongTermFrameIdx` 0 and no choice.
    pub slot: u8,
    /// How many slots exist — `max_long_term_frame_idx_plus1`, restated on every P
    /// because an IDR resets it to one.
    pub max_slots: u8,
    /// P only: the slot predicted from.
    pub reference_slot: Option<u8>,
}

/// A packed slice header over 15 bytes without its emulation prevention, and its bit count.
/// `None` for a shorter one, which goes to the driver as it is. A later slice's address makes a
/// header long, and so do held pictures that lie far apart after losses, in the only slice too.
///
/// iHD takes an escaped slice header's length as the count of bytes to leave alone, in a
/// four-bit field: 16 reads as 0, and an emulation byte lands inside the start code. For an
/// unescaped header it counts the start code alone, and the hardware escapes the rest.
pub fn unescaped_long_header(header: &[u8], bits: u32) -> Option<(Vec<u8>, u32)> {
    if header.len() <= 15 {
        return None;
    }
    let raw = pf_bitstream::sei::strip_emulation_prevention(header);
    let bits = bits - 8 * (header.len() - raw.len()) as u32;
    Some((raw, bits))
}

/// The slice header as a packed header: its bytes, and how many of their bits
/// are header.
///
/// Both drivers want it, differently. radeonsi parses it for the NAL header and
/// the marking syntax, then templates its own; iHD copies exactly `bits` and
/// writes slice data from the next bit. So the count excludes the stop bit and
/// alignment that byte-complete the buffer — a byte length × 8 is off by up to
/// seven bits and the slice data lands mid-header.
///
/// `first_mb` is the slice's first macroblock, 0 for a picture's first slice. The reference
/// list and the marking are the picture's, so each of its slices repeats them.
pub fn packed_slice_header(
    sps: &Sps,
    pps: &Pps,
    slice: PictureSlice,
    first_mb: u32,
) -> (Vec<u8>, u32) {
    // Type 2 is the SPS's choice precisely so there is no per-slice POC syntax.
    debug_assert_eq!(sps.pic_order_cnt_type, 2);
    debug_assert!(
        !slice.is_idr || slice.slot == 0,
        "an IDR is long-term index 0"
    );
    debug_assert!(slice.is_idr || slice.reference_slot.is_some());
    let long_term = slice.max_slots > 1;
    let mut buf = Vec::new();
    let write = |w: &mut NaluWriter<&mut Vec<u8>>| -> NaluWriterResult<()> {
        if slice.is_idr {
            w.write_header(3, NaluType::SliceIdr as u8)?;
        } else {
            w.write_header(2, NaluType::Slice as u8)?;
        }
        w.write_ue(first_mb)?; // first_mb_in_slice
        w.write_ue(if slice.is_idr { 7u32 } else { 5 })?; // slice_type: 7 = I, 5 = P
        w.write_ue(u32::from(pps.pic_parameter_set_id))?;
        w.write_f(
            usize::from(sps.log2_max_frame_num_minus4) + 4,
            u32::from(slice.frame_num),
        )?;
        if slice.is_idr {
            w.write_ue(u32::from(slice.idr_pic_id))?;
        } else {
            w.write_f(1, 1u32)?; // num_ref_idx_active_override_flag
            w.write_ue(0u32)?; // num_ref_idx_l0_active_minus1: one reference
            w.write_f(1, u32::from(long_term))?; // ref_pic_list_modification_flag_l0
            if long_term {
                // The list starts as every long-term picture by index; put ours first.
                w.write_ue(2u32)?; // modification_of_pic_nums_idc: long_term_pic_num
                w.write_ue(u32::from(slice.reference_slot.unwrap_or(0)))?;
                w.write_ue(3u32)?; // end of modifications
            }
        }
        // dec_ref_pic_marking: this picture becomes the long-term reference in its
        // slot, replacing whatever held it. A short-term one replaces the oldest unasked.
        if slice.is_idr {
            w.write_f(1, 0u32)?; // no_output_of_prior_pics_flag
            w.write_f(1, u32::from(long_term))?; // long_term_reference_flag: LongTermFrameIdx 0
        } else {
            w.write_f(1, u32::from(long_term))?; // adaptive_ref_pic_marking_mode_flag
        }
        if long_term && !slice.is_idr {
            w.write_ue(4u32)?; // MMCO 4: max_long_term_frame_idx_plus1
            w.write_ue(u32::from(slice.max_slots))?;
            w.write_ue(6u32)?; // MMCO 6: mark the current picture long-term
            w.write_ue(u32::from(slice.slot))?;
            w.write_ue(0u32)?; // end of operations
        }
        if pps.entropy_coding_mode_flag && !slice.is_idr {
            w.write_ue(0u32)?; // cabac_init_idc
        }
        w.write_se(0i32)?; // slice_qp_delta
        if pps.deblocking_filter_control_present_flag {
            w.write_ue(0u32)?; // disable_deblocking_filter_idc
            w.write_se(0i32)?; // slice_alpha_c0_offset_div2
            w.write_se(0i32)?; // slice_beta_offset_div2
        }
        // Not header: the stop bit makes the header's last bit findable from the
        // bytes alone, and the alignment lets the writer flush.
        w.write_f(1, 1u32)?;
        while !w.aligned() {
            w.write_f(1, 0u32)?;
        }
        Ok(())
    };
    write(&mut NaluWriter::new(&mut buf, true))
        .expect("writing to a Vec cannot fail, and every value fits its field");
    let trailing = buf.last().map_or(0, |b| b.trailing_zeros() + 1);
    let bits = buf.len() as u32 * 8 - trailing;
    (buf, bits)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use cros_codecs::codec::h264::parser::Nalu;
    use cros_codecs::codec::h264::parser::Parser;
    use cros_codecs::codec::h264::parser::SliceHeader;
    use cros_codecs::codec::h264::parser::SliceType;

    use super::*;

    fn params() -> SessionParams {
        SessionParams {
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            bitrate_bps: 20_000_000,
            slots: 2,
            max_num_reorder_frames: 0,
            initial_qp: 26,
            vbv_frames: 1.0,
            full_range: true,
            slices: 1,
        }
    }

    /// 1080p60 is 489 600 macroblocks a second, past level 4.1's 245 760, and
    /// 4.2's DPB holds four frames: 5.0 holds the kept pair. 4K30 is 972 000 a
    /// second in 32 400 macroblocks, which 5.1 holds. 4K60 needs 5.2; the DPB
    /// holds five at both. 4K120 fits 6.0 and 4K144 fits 6.1; both keep the ring's cap of 8.
    #[test]
    fn the_level_follows_the_picture_rate() {
        let p = params();
        assert_eq!(p.h264_level() as u8, Level::L5 as u8, "1080p60");
        assert_eq!(p.h264_max_slots(), 8);
        let uhd = SessionParams {
            width: 3840,
            height: 2160,
            ..params()
        };
        assert_eq!(uhd.h264_level() as u8, Level::L5_2 as u8, "4K60");
        assert_eq!(uhd.h264_max_slots(), 4);
        let uhd30 = SessionParams { fps_num: 30, ..uhd };
        assert_eq!(uhd30.h264_level() as u8, Level::L5_1 as u8, "4K30");
        assert_eq!(uhd30.h264_max_slots(), 4);
        let uhd120 = SessionParams {
            fps_num: 120,
            ..uhd
        };
        assert_eq!(uhd120.h264_level() as u8, Level::L6 as u8, "4K120");
        assert_eq!(uhd120.h264_max_slots(), 8);
        let uhd144 = SessionParams {
            fps_num: 144,
            ..uhd
        };
        assert_eq!(uhd144.h264_level() as u8, Level::L6_1 as u8, "4K144");
        assert_eq!(uhd144.h264_max_slots(), 8);
        let small = SessionParams {
            width: 320,
            height: 240,
            ..params()
        };
        assert_eq!(small.h264_level() as u8, Level::L4_1 as u8);
        assert_eq!(small.sps().level_idc as u8, Level::L4_1 as u8);
        // A driver that stops at 5.2 gets its level, with the pool that level has.
        let (level, slots) = h264_level(3840, 2160, 120, 1, 52);
        assert_eq!((level as u8, slots), (52, 4));
    }

    /// Eight pictures set the level at 1080p and at 4K, the frame rate elsewhere, and
    /// the anchor's reach is the level's DPB: more slots than it holds would write a
    /// non-conforming SPS.
    #[test]
    fn an_hevc_stream_states_the_level_it_needs() {
        for (width, height, fps_num, level, slots) in [
            (1280, 720, 60, 120, 11),
            (1280, 720, 120, 123, 11),
            (1920, 1080, 60, 150, 15),
            (1920, 1080, 120, 150, 15),
            (2560, 1440, 60, 150, 11),
            (2560, 1440, 100, 153, 11),
            (2560, 1440, 165, 156, 11),
            (3440, 1440, 100, 153, 7),
            (3840, 2160, 30, 180, 15),
            (3840, 2160, 60, 180, 15),
            (3840, 2160, 120, 180, 15),
            // 8K holds six pictures at every level.
            (7680, 4320, 30, 180, 5),
            // Past the frame rate of 6.0.
            (3840, 2160, 240, 180, 15),
            (7680, 4320, 60, 180, 5),
            // A side over 4.1's 4222 samples.
            (6400, 320, 30, 150, 15),
        ] {
            let p = SessionParams {
                width,
                height,
                fps_num,
                ..params()
            };
            assert_eq!(p.hevc_level_idc(), level, "{width}x{height}@{fps_num}");
            assert_eq!(p.hevc_max_slots(), slots, "{width}x{height}@{fps_num}");
        }
        assert_eq!(hevc_level(1280, 720, 120, 2, HEVC_DPB_PICTURES).0, 120);
        // A smaller pool needs no 5.0.
        assert_eq!(hevc_level(1920, 1088, 60, 1, 6), (123, 6));
    }

    /// A one-frame VBV at 60 fps is a sixtieth of the rate, and the frame rate
    /// travels as `num | den << 16` — a bare integer means 59.94 arrives as 59.
    #[test]
    fn rate_control_sizes_the_vbv_in_frames() {
        let p = SessionParams {
            bitrate_bps: 6_000_000,
            fps_num: 60000,
            fps_den: 1001,
            ..params()
        };
        let (rc, hrd, fr) = p.rate_control();
        assert_eq!(rc.bits_per_second, 6_000_000);
        assert_eq!(rc.target_percentage, 100, "CBR");
        assert_eq!(rc.window_size, 17, "one frame at 59.94, in whole ms");
        assert_eq!(rc.rc_flags & 0b110, 0b110, "no frame skip, no filler");
        assert_eq!(hrd.buffer_size, 100_100, "6 Mbps / 59.94");
        assert!(hrd.initial_buffer_fullness < hrd.buffer_size);
        assert_eq!(fr.framerate & 0xffff, 60000);
        assert_eq!(fr.framerate >> 16, 1001);
    }

    /// 1080 is not a multiple of 16, so the coded height is 1088 and the difference
    /// rides as a crop. Encoding 1080 rows instead would be a different picture.
    #[test]
    fn a_height_off_the_macroblock_grid_is_cropped_not_shrunk() {
        let p = params();
        assert_eq!(p.width_in_mbs(), 120);
        assert_eq!(p.height_in_mbs(), 68);
        assert_eq!(p.mbs_per_picture(), 120 * 68);

        // (1088 - 1080) / 2 chroma units, on the bottom edge only.
        let sps = p.sps();
        assert!(sps.frame_cropping_flag);
        assert_eq!(sps.frame_crop_bottom_offset, 4);
        assert_eq!(sps.frame_crop_right_offset, 0);
        assert_eq!(sps.frame_crop_top_offset, 0);
        assert_eq!(sps.frame_crop_left_offset, 0);
    }

    /// The reorder bound is the whole reason we pack our own SPS. Round-trip it
    /// through the parser the client actually uses, not through our own opinion.
    #[test]
    fn an_authored_sps_states_the_reorder_bound() {
        let p = params();
        let sps = p.sps();
        assert_eq!(
            sps.max_num_ref_frames, 3,
            "two slots and the gap placeholder"
        );
        assert!(sps.vui_parameters.bitstream_restriction_flag);
        assert_eq!(sps.vui_parameters.max_num_reorder_frames, 0);
        // And the colour: a parser reading it back sees BT.709 at the session's range.
        for full_range in [true, false] {
            let p = SessionParams {
                full_range,
                ..params()
            };
            let sps = p.sps();
            let (packed_sps, _) = packed_parameter_sets(&sps, &p.pps(Rc::clone(&sps)));
            let mut parser = Parser::default();
            let nalu = Nalu::next(&mut Cursor::new(&packed_sps[..])).unwrap();
            let parsed = parser.parse_sps(&nalu).unwrap();
            let vui = &parsed.vui_parameters;
            assert!(vui.video_signal_type_present_flag && vui.colour_description_present_flag);
            assert_eq!(vui.video_full_range_flag, full_range);
            assert_eq!(
                (
                    vui.colour_primaries,
                    vui.transfer_characteristics,
                    vui.matrix_coefficients
                ),
                (1, 1, 1)
            );
        }
        // E.2.1: never below max_num_ref_frames, or a conforming decoder livelocks
        // waiting for a DPB that can never drain.
        assert!(
            sps.vui_parameters.max_dec_frame_buffering >= u32::from(sps.max_num_ref_frames),
            "max_dec_frame_buffering must not sit below max_num_ref_frames"
        );
    }

    /// The two descriptions must agree. A VA buffer that disagrees with the packed
    /// header is a stream whose header and macroblocks describe different pictures.
    #[test]
    fn the_va_sequence_buffer_agrees_with_the_packed_sps() {
        let p = params();
        let sps = p.sps();
        let seq = p.va_sequence(&sps);

        assert_eq!(seq.picture_width_in_mbs, 120);
        assert_eq!(seq.picture_height_in_mbs, 68);
        assert_eq!(seq.bits_per_second, 20_000_000);
        assert_eq!(seq.max_num_ref_frames, u32::from(sps.max_num_ref_frames));

        // chroma_format_idc 1 in the low two bits, frame_mbs_only above it.
        assert_eq!(seq.seq_fields & 0x3, 1);
        assert_eq!((seq.seq_fields >> 2) & 1, 1);
        assert_eq!((seq.seq_fields >> 5) & 1, 1, "direct_8x8_inference");
        assert_eq!((seq.seq_fields >> 10) & 0x3, 2, "pic_order_cnt_type 2");

        // The bit the whole exercise is for.
        assert_eq!((seq.vui_fields >> 2) & 1, 1, "bitstream_restriction");
        assert_eq!(seq.vui_parameters_present_flag, 1);

        // Cropping is carried, not silently dropped.
        assert_eq!(seq.frame_cropping_flag, 1);
        assert_eq!(seq.frame_crop_bottom_offset, 4);
    }

    /// Parse a slice header the way the client does, with our own parameter sets
    /// active.
    fn parse_slice(p: &SessionParams, bytes: &[u8]) -> SliceHeader {
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));
        let (packed_sps, packed_pps) = packed_parameter_sets(&sps, &pps);
        let mut parser = Parser::default();
        let nalu = Nalu::next(&mut Cursor::new(&packed_sps[..])).unwrap();
        parser.parse_sps(&nalu).unwrap();
        let nalu = Nalu::next(&mut Cursor::new(&packed_pps[..])).unwrap();
        parser.parse_pps(&nalu).unwrap();
        let nalu = Nalu::next(&mut Cursor::new(bytes)).unwrap();
        parser.parse_slice_header(nalu).unwrap().header
    }

    /// The parser counts the header's bits from the NAL header byte, with
    /// emulation prevention taken back out; the driver's count starts at the
    /// start code and keeps it in.
    fn driver_bits(header: &SliceHeader) -> u32 {
        (32 + header.header_bit_size + 8 * header.n_emulation_prevention_bytes) as u32
    }

    /// The bit count is the contract: iHD writes slice data from that bit. The
    /// parser that reads the header back is the independent measure of where it
    /// ends, and a P header is deliberately not byte-aligned so a length × 8
    /// cannot pass by luck.
    #[test]
    fn the_packed_slice_header_reports_its_exact_bit_length() {
        let p = params();
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));

        let idr = PictureSlice {
            is_idr: true,
            frame_num: 0,
            idr_pic_id: 1,
            slot: 0,
            max_slots: 4,
            reference_slot: None,
        };
        let (bytes, bits) = packed_slice_header(&sps, &pps, idr, 0);
        assert_eq!(bytes[4] & 0x1f, 5, "an IDR slice NALU");
        let header = parse_slice(&p, &bytes);
        assert_eq!(header.slice_type, SliceType::I);
        assert_eq!(header.frame_num, 0);
        assert_eq!(header.idr_pic_id, 1);
        assert!(header.dec_ref_pic_marking.long_term_reference_flag);
        assert_eq!(bits, driver_bits(&header));

        let p_slice = PictureSlice {
            is_idr: false,
            frame_num: 7,
            idr_pic_id: 1,
            slot: 2,
            max_slots: 4,
            reference_slot: Some(1),
        };
        let (bytes, bits) = packed_slice_header(&sps, &pps, p_slice, 0);
        assert_eq!(bytes[4] & 0x1f, 1, "a non-IDR slice NALU");
        assert_ne!(
            bytes[4] >> 5,
            0,
            "a reference picture has a non-zero nal_ref_idc"
        );
        let header = parse_slice(&p, &bytes);
        assert_eq!(header.slice_type, SliceType::P);
        assert_eq!(header.frame_num, 7);
        assert!(header.num_ref_idx_active_override_flag);
        assert_eq!(header.num_ref_idx_l0_active_minus1, 0);
        // The reference is named by slot, and this picture takes slot 2.
        let modification = &header.ref_pic_list_modification_l0[0];
        assert_eq!(modification.modification_of_pic_nums_idc, 2);
        assert_eq!(modification.long_term_pic_num, 1);
        let marking = &header.dec_ref_pic_marking;
        assert!(marking.adaptive_ref_pic_marking_mode_flag);
        let ops: Vec<(u8, u32)> = marking
            .inner
            .iter()
            .map(|op| {
                let arg = match op.memory_management_control_operation {
                    4 => op.max_long_term_frame_idx.to_value_plus1(),
                    _ => op.long_term_frame_idx,
                };
                (op.memory_management_control_operation, arg)
            })
            .collect();
        assert_eq!(ops, vec![(4, 4), (6, 2)]);
        assert_eq!(bits, driver_bits(&header));
        assert_ne!(bits % 8, 0, "this header is not byte-aligned, by design");
    }

    /// One slot is a client that holds one reference: the SPS says so, and no slice asks for a
    /// long-term picture or for another order.
    #[test]
    fn one_slot_is_one_plain_reference() {
        let mut p = params();
        p.slots = 1;
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));
        assert_eq!(sps.max_num_ref_frames, 1);
        assert_eq!(sps.vui_parameters.max_dec_frame_buffering, 1);
        let idr = PictureSlice {
            is_idr: true,
            frame_num: 0,
            idr_pic_id: 1,
            slot: 0,
            max_slots: 1,
            reference_slot: None,
        };
        let next = PictureSlice {
            is_idr: false,
            frame_num: 7,
            reference_slot: Some(0),
            ..idr
        };
        for picture in [idr, next] {
            let (bytes, bits) = packed_slice_header(&sps, &pps, picture, 0);
            let header = parse_slice(&p, &bytes);
            assert_eq!(header.frame_num, picture.frame_num);
            assert!(!header.ref_pic_list_modification_flag_l0);
            let marking = &header.dec_ref_pic_marking;
            assert!(!marking.long_term_reference_flag);
            assert!(!marking.adaptive_ref_pic_marking_mode_flag);
            assert_eq!(bits, driver_bits(&header));
        }
    }

    /// 15 bytes is the longest escaped header iHD can count. A longer one loses its emulation
    /// bytes, and the bits they took.
    #[test]
    fn a_long_slice_header_goes_unescaped() {
        assert!(unescaped_long_header(&[0x41; 15], 117).is_none());
        let mut header = vec![0, 0, 0, 1, 0x41, 0, 0, 3, 1];
        header.resize(17, 0x55);
        let (raw, bits) = unescaped_long_header(&header, 131).unwrap();
        assert_eq!(raw[..8], [0, 0, 0, 1, 0x41, 0, 0, 1]);
        assert_eq!((raw.len(), bits), (16, 123));
    }

    /// Slice k of a picture differs from the first in `first_mb_in_slice` and nothing else: the
    /// client's parser reads the same reference, the same marking and an exact bit length.
    #[test]
    fn every_slice_repeats_the_pictures_reference_syntax() {
        let p = params();
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));
        let idr = PictureSlice {
            is_idr: true,
            frame_num: 0,
            idr_pic_id: 1,
            slot: 0,
            max_slots: 4,
            reference_slot: None,
        };
        let recovery = PictureSlice {
            is_idr: false,
            frame_num: 7,
            slot: 2,
            reference_slot: Some(1),
            ..idr
        };
        for picture in [idr, recovery] {
            let (bytes, _) = packed_slice_header(&sps, &pps, picture, 0);
            let first = parse_slice(&p, &bytes);
            for n in [4, 8, 16] {
                let (width, rows) = (p.width_in_mbs().into(), p.height_in_mbs().into());
                for span in crate::slices::cut_slices(width, rows, n, 32, 0x10) {
                    let (bytes, bits) = packed_slice_header(&sps, &pps, picture, span.first);
                    let header = parse_slice(&p, &bytes);
                    assert_eq!(header.first_mb_in_slice, span.first);
                    assert_eq!(bits, driver_bits(&header));
                    let same = SliceHeader {
                        first_mb_in_slice: first.first_mb_in_slice,
                        header_bit_size: first.header_bit_size,
                        n_emulation_prevention_bytes: first.n_emulation_prevention_bytes,
                        ..header
                    };
                    assert_eq!(same, first, "slice at macroblock {}", span.first);
                }
            }
        }
    }

    /// The driver is told what the packed PPS says, or radeonsi regenerates a PPS that
    /// disagrees with the one we authored. The PPS is read back from its bytes, so a flag
    /// the writer drops fails here.
    #[test]
    fn the_va_picture_fields_agree_with_the_pps() {
        let p = params();
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));
        let (packed_sps, packed_pps) = packed_parameter_sets(&sps, &pps);
        let mut parser = Parser::default();
        let nalu = Nalu::next(&mut Cursor::new(&packed_sps[..])).unwrap();
        parser.parse_sps(&nalu).unwrap();
        let nalu = Nalu::next(&mut Cursor::new(&packed_pps[..])).unwrap();
        let parsed = parser.parse_pps(&nalu).unwrap();
        assert!(parsed.entropy_coding_mode_flag, "CABAC");
        assert!(parsed.transform_8x8_mode_flag, "8x8 transform");

        let fields = va_pic_fields(&pps, true);
        assert_eq!(fields & 1, 1, "idr_pic_flag");
        assert_eq!((fields >> 1) & 0x3, 1, "reference_pic_flag");
        assert_eq!((fields >> 3) & 1, 1, "entropy_coding_mode");
        assert_eq!((fields >> 8) & 1, 1, "transform_8x8_mode");
        assert_eq!((fields >> 9) & 1, 1, "deblocking_filter_control_present");
        assert_eq!(va_pic_fields(&pps, false) & 1, 0);
    }

    /// The bytes a joining client reads first. Two NALUs, SPS then PPS, each with a
    /// start code — anything else and the decoder has no parameter sets.
    #[test]
    fn the_parameter_set_au_is_an_sps_then_a_pps() {
        let p = params();
        let sps = p.sps();
        let pps = p.pps(Rc::clone(&sps));
        let (packed_sps, packed_pps) = packed_parameter_sets(&sps, &pps);

        // nal_unit_type is the low 5 bits of the byte after the start code.
        for (bytes, want) in [(&packed_sps, 7u8), (&packed_pps, 8u8)] {
            let start = (0..bytes.len().saturating_sub(3))
                .find(|&i| bytes[i..i + 4] == [0, 0, 0, 1])
                .expect("each set carries its own start code");
            assert_eq!(bytes[start + 4] & 0x1f, want);
        }
    }
}

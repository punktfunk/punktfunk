//! The client's bitstream planners on a stream a host sends.
//!
//! The input is a raw stream, so a vendored vector is a seed as it stands: Annex-B for H.264
//! and H.265, IVF for AV1. Every codec's planner reads every input, one access unit at a time
//! with its state carried across them, as a session does; so do the recoders a client runs on
//! the same units: the H.265 POC widener, the AV1 concealer, and the H.265 concealer both strict
//! and in the mode the FFI builds. Each plan then becomes the V4L2, VAAPI and D3D11VA submission
//! a client would make, every reference resolved. The code it reaches holds no `unsafe`: a
//! finding is a panic on the client's decode thread.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pf_bitstream::av1::{self, conceal::Av1Concealer, tiles::plan_bitstream, Av1Planner};
use pf_bitstream::h264::H264Planner;
use pf_bitstream::h265::{conceal::H265Concealer, poc_widen::PocWidener, H265Planner};
use pf_bitstream::slots::SlotMap;
use pf_bitstream::testing::{split_h264_aus, split_h265_aus};

/// A VAAPI surface table as long as the largest slot map.
const SURFACES: [u32; 17] = [0; 17];

/// IVF frames: a 32-byte file header, then `size u32 ‖ pts u64 ‖ payload` each. A short last
/// frame is read as far as it goes.
fn ivf_frames(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = stream.get(32..).unwrap_or(&[]);
    std::iter::from_fn(move || {
        let size = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let body = rest.get(12..)?;
        let (frame, after) = body.split_at(size.min(body.len()));
        rest = after;
        Some(frame)
    })
}

/// A client's slot map for a DPB of `max_dpb_frames`, made again when the stream changes it.
fn fit(map: &mut SlotMap, max_dpb_frames: usize) -> &mut SlotMap {
    if map.capacity() != max_dpb_frames + 1 {
        *map = SlotMap::new(max_dpb_frames);
    }
    map
}

fuzz_target!(|data: &[u8]| {
    let mut h264 = H264Planner::new();
    let (mut va, mut dx) = (SlotMap::new(0), SlotMap::new(0));
    for au in split_h264_aus(data) {
        let Ok(plan) = h264.plan_au(au) else { continue };
        let n = plan.picture.max_dpb_frames;
        let _ = pf_vaapi::plan_to_va(&plan, au, fit(&mut va, n), &SURFACES, 0);
        if let Ok(d) = pf_dxvadec::plan_to_dxva(&plan, fit(&mut dx, n), 1) {
            for &id in &d.release_after_decode {
                dx.release(id);
            }
        }
    }
    let mut h265 = H265Planner::new();
    let mut widener = PocWidener::new();
    let mut strict = H265Concealer::new();
    let mut tolerant = H265Concealer::new().tolerating_unreached();
    let (mut va, mut dx) = (SlotMap::new(0), SlotMap::new(0));
    for au in split_h265_aus(data) {
        if let Ok(plan) = h265.plan_au(au) {
            let n = plan.picture.max_dpb_frames;
            let _ = pf_v4l2dec::hevc::fill(&plan, au, |_| Some(0), au.len() % 2 == 0);
            let _ = pf_vaapi::plan_to_va_h265(&plan, au, fit(&mut va, n), &SURFACES, 0);
            let _ = pf_dxvadec::plan_to_dxva_h265(&plan, fit(&mut dx, n), 1);
        }
        let _ = widener.widen(au);
        let _ = strict.conceal(au);
        let _ = tolerant.conceal(au);
    }
    let mut planner = Av1Planner::new();
    let mut av1_concealer = Av1Concealer::new();
    let (mut va, mut dx) = (
        SlotMap::new(av1::NUM_REF_SLOTS),
        SlotMap::new(av1::NUM_REF_SLOTS),
    );
    for unit in ivf_frames(data) {
        let _ = av1::sequence_info(unit);
        let _ = av1_concealer.conceal(unit);
        for plan in planner.plan_au(unit).unwrap_or_default() {
            let _ = plan_bitstream(unit, &plan.tiles, &plan.header);
            let _ = pf_vaapi::plan_to_va_av1(&plan, unit, &mut va, &SURFACES, 0);
            if let Ok(d) = pf_dxvadec::plan_to_dxva_av1(unit, &plan, &mut dx) {
                for &id in &d.release_after_decode {
                    dx.release(id);
                }
            }
        }
    }
});

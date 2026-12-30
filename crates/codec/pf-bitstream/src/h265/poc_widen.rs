//! Recode an HEVC stream with a 16-bit picture order count and one current reference per
//! picture. Both leave the decode bit-exact. Amlogic's decoder needs both. A GameStream host
//! sends the wide count so a repair frame behind a long loss still finds its reference.
//!
//! Amlogic's decoder resolves a long-term reference whose picture lies behind a POC lsb wrap one
//! cycle off, misses it, and shows nothing until the next IDR. AMF codes a 4-bit lsb, so that
//! is every 16 frames. With 16 bits a long-term entry sits in the current cycle, the form
//! the decoder resolves. Every picture keeps its `PicOrderCntVal`.
//!
//! NVENC marks every long-term picture it holds as current in each slice, though the slice
//! predicts from one picture. The decoder takes the third picture after an IDR for an error
//! frame, and every picture after it. A P slice with one active reference gets its set with
//! that one picture current ([`one_current`]); the others stay in the set, unused.
//!
//! After a loss NVENC goes on naming the lost picture, for as long as it marks every frame
//! long-term. The rewritten set leaves out every picture the decoder never got.
//! [`PocWidener::keeping_count`] does that and leaves the count in the stream's own width.
//!
//! A picture after a gap of half a cycle or more gets the POC its long-term entries need:
//! the widener knows which pictures the decoder holds.
//!
//! VideoToolbox names retired short-term pictures at the POC wrap.
//! [`PocWidener::repairing_missing`] leaves those out and passes every complete set through.

use std::borrow::Cow;
use std::io::Cursor;
use std::ops::Range;

use cros_codecs::codec::h265::parser::{Nalu, Parser, Pps, ShortTermRefPicSet, SliceHeader, Sps};

use super::conceal::{ceil_log2, escape, read_bit, unescape, Bits};

/// The widened `log2_max_pic_order_cnt_lsb`, the largest the syntax allows.
const WIDE_BITS: u32 = 16;
/// From here a keyframe is due: an IDR restarts the count before the 16-bit wrap.
const REFRESH_AT: i32 = 0xE000;
/// A keyframe is due too once a held picture is this old: no slice can name one 2^15 back, and
/// NVENC keeps a short-term picture for good while it marks every frame long-term.
const OLDEST_HELD: i32 = 0x7000;
/// Cycles a gap may have swallowed. 8 × 16 frames is two seconds at 60 Hz.
const GAP_CYCLES: i32 = 8;

/// One elementary stream's widener. Feed every access unit the decoder gets, in order.
#[derive(Default)]
pub struct PocWidener {
    parser: Parser,
    /// The stream's own count width stays.
    keep_count: bool,
    /// Leave complete reference sets untouched.
    only_missing: bool,
    /// `PicOrderCntVal` of the picture in progress and of the last TemporalId 0 reference.
    cur: i32,
    prev_tid0: i32,
    /// POCs the decoder should hold: the last picture and what its RPS kept.
    held: Vec<i32>,
    /// Those of `held` that were fed.
    got: Vec<i32>,
    refresh_asked: bool,
}

impl PocWidener {
    pub fn new() -> Self {
        Self::default()
    }

    /// For a decoder that takes the stream's own count: rewrites reference sets and no more.
    pub fn keeping_count() -> Self {
        Self {
            keep_count: true,
            ..Self::default()
        }
    }

    /// Keep the count. Repair an incomplete set when its one active reference is present.
    pub fn repairing_missing() -> Self {
        Self {
            only_missing: true,
            ..Self::keeping_count()
        }
    }

    /// `true` once per keyframe interval when the count nears its 16-bit wrap, or a held picture
    /// the reach of a slice: ask the host for a keyframe.
    pub fn refresh_due(&mut self) -> bool {
        let old = self.held.iter().any(|poc| self.cur - poc >= OLDEST_HELD);
        let due = !self.keep_count && !self.refresh_asked && (old || self.cur >= REFRESH_AT);
        self.refresh_asked |= due;
        due
    }

    /// Recode an access unit, owning the output even when nothing changes.
    pub fn widen(&mut self, au: &[u8]) -> Option<Vec<u8>> {
        self.recode(au).map(Cow::into_owned)
    }

    /// Recode an access unit. An unchanged unit stays borrowed. `None` means the stream
    /// cannot be recoded: long-term candidates in the SPS, a parameter set or slice header
    /// that does not parse, or a NAL header cut short. Discard this recoder and wait for a
    /// keyframe on failure.
    pub fn recode<'a>(&mut self, au: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let mut out: Option<Vec<u8>> = None;
        let mut copied = 0;
        // Every slice of a picture codes the same set and has its own reference list: only
        // a picture in one slice gets its set rewritten.
        let single = vcl_nals(au) == 1;
        let mut cursor = Cursor::new(au);
        while let Some(nalu) = next_nal(&mut cursor).ok()? {
            let at = cursor.position() as usize;
            let stop = at + nalu.size;
            cursor.set_position(stop as u64);
            let nal = au.get(at..stop)?;
            let nal_type = (nal.first()? >> 1) & 0x3f;
            let tid = (nal.get(1)? & 7).saturating_sub(1);
            let replacement = match nal_type {
                32 => {
                    self.parser.parse_vps(&nalu).ok()?;
                    None
                }
                33 => {
                    let sps = self.parser.parse_sps(&nalu).ok()?;
                    if sps.num_long_term_ref_pics_sps != 0 {
                        return None;
                    }
                    if self.keep_count {
                        None
                    } else {
                        Some(widen_sps(nal)?)
                    }
                }
                34 => {
                    self.parser.parse_pps(&nalu).ok()?;
                    None
                }
                0..=9 | 16..=21 => {
                    let slice = self.parser.parse_slice_header(nalu).ok()?;
                    let hdr = &slice.header;
                    let pps = self.parser.get_pps(hdr.pic_parameter_set_id)?.clone();
                    let sps = &pps.sps;
                    let bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
                    let idr = nal_type == 19 || nal_type == 20;
                    if hdr.first_slice_segment_in_pic_flag {
                        self.begin_picture(hdr, nal_type, tid, bits);
                    }
                    let untouched = if self.keep_count {
                        !single
                    } else {
                        bits == WIDE_BITS
                    };
                    let replacement = if idr || hdr.dependent_slice_segment_flag || untouched {
                        None
                    } else {
                        let pic = Picture {
                            cur: self.cur,
                            lt: long_term_pocs(hdr, self.cur, bits, &self.held),
                            got: &self.got,
                            single,
                            to_bits: if self.keep_count { bits } else { WIDE_BITS },
                            only_missing: self.only_missing,
                        };
                        match widen_slice(nal, nal_type, hdr, &pps, &pic)? {
                            Cow::Owned(bytes) => Some(bytes),
                            Cow::Borrowed(_) => None,
                        }
                    };
                    if hdr.first_slice_segment_in_pic_flag {
                        self.end_picture(hdr, sps, bits);
                    }
                    replacement
                }
                _ => None,
            };
            if let Some(replacement) = replacement {
                let out = out.get_or_insert_with(|| Vec::with_capacity(au.len() + 16));
                out.extend_from_slice(&au[copied..at]);
                out.extend_from_slice(&replacement);
                copied = stop;
            }
        }
        match out {
            Some(mut out) => {
                out.extend_from_slice(&au[copied..]);
                Some(Cow::Owned(out))
            }
            None => Some(Cow::Borrowed(au)),
        }
    }

    /// 8.3.1, then the gap rule: the smallest later cycle whose used long-term entries all
    /// name held pictures.
    fn begin_picture(&mut self, hdr: &SliceHeader, nal_type: u8, tid: u8, bits: u32) {
        let max = 1i32 << bits;
        let lsb = i32::from(hdr.pic_order_cnt_lsb);
        if (16..=20).contains(&nal_type) {
            // IDR and BLA restart the count.
            self.cur = if nal_type >= 19 { 0 } else { lsb };
            self.refresh_asked = false;
        } else {
            let prev_lsb = self.prev_tid0 & (max - 1);
            let msb = self.prev_tid0 - prev_lsb;
            self.cur = lsb
                + if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
                    msb + max
                } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
                    msb - max
                } else {
                    msb
                };
            let used = |cur: i32| {
                let n = usize::from(hdr.num_long_term_pics);
                long_term_pocs(hdr, cur, bits, &[])
                    .into_iter()
                    .zip(hdr.used_by_curr_pic_lt)
                    .zip(hdr.delta_poc_msb_present_flag)
                    .take(n)
                    .filter(|&((_, used), msb)| used && msb)
                    .map(|((poc, _), _)| poc)
                    .collect::<Vec<_>>()
            };
            let fits = |cur: i32| used(cur).iter().all(|p| self.held.contains(p));
            if !used(self.cur).is_empty() && !fits(self.cur) {
                if let Some(k) = (1..=GAP_CYCLES).find(|k| fits(self.cur + k * max)) {
                    self.cur += k * max;
                }
            }
        }
        // RASL, RADL and sub-layer non-reference pictures never anchor the next POC.
        let sub_layer_non_ref = nal_type < 16 && nal_type % 2 == 0;
        if tid == 0 && !(6..=9).contains(&nal_type) && !sub_layer_non_ref {
            self.prev_tid0 = self.cur;
        }
    }

    /// What the decoder holds for the next picture: this one and every RPS entry.
    fn end_picture(&mut self, hdr: &SliceHeader, sps: &Sps, bits: u32) {
        let mut held = vec![self.cur];
        if let Some(rps) = short_term_set(hdr, sps) {
            let s0 = &rps.delta_poc_s0[..usize::from(rps.num_negative_pics).min(16)];
            let s1 = &rps.delta_poc_s1[..usize::from(rps.num_positive_pics).min(16)];
            held.extend(s0.iter().chain(s1).map(|d| self.cur + d));
        }
        held.extend(long_term_pocs(hdr, self.cur, bits, &self.held));
        self.got.retain(|poc| held[1..].contains(poc));
        self.got.push(self.cur);
        self.held = held;
    }
}

/// `PicOrderCntVal` of each slice long-term entry (8.3.2). An entry without its msb names
/// the held picture with that lsb, else the nearest earlier one.
fn long_term_pocs(hdr: &SliceHeader, cur: i32, bits: u32, held: &[i32]) -> Vec<i32> {
    let max = 1i32 << bits;
    let lsb = cur & (max - 1);
    (0..usize::from(hdr.num_long_term_pics).min(16))
        .map(|i| {
            let lt_lsb = hdr.poc_lsb_lt[i] as i32;
            if hdr.delta_poc_msb_present_flag[i] {
                // The parser holds DeltaPocMsbCycleLt, already summed (7-52).
                cur - hdr.delta_poc_msb_cycle_lt[i] as i32 * max - (lsb - lt_lsb)
            } else {
                let nearest = cur - (lsb - lt_lsb).rem_euclid(max);
                *held
                    .iter()
                    .find(|&&p| p & (max - 1) == lt_lsb)
                    .unwrap_or(&nearest)
            }
        })
        .collect()
}

/// Where an SPS RBSP codes `log2_max_pic_order_cnt_lsb_minus4`: the bit the field starts at,
/// the count's width in bits, and the bit behind the field.
fn poc_width(rbsp: &[u8]) -> Option<(usize, u32, usize)> {
    let mut b = Bits {
        data: rbsp,
        pos: 16,
    };
    b.u(4)?; // sps_video_parameter_set_id
    let sub_layers = b.u(3)?;
    b.u(1)?; // sps_temporal_id_nesting_flag
    b.pos += 96; // general profile, tier and level
    let present: Vec<(bool, bool)> = (0..sub_layers)
        .map(|_| Some((b.flag()?, b.flag()?)))
        .collect::<Option<_>>()?;
    if sub_layers > 0 {
        b.pos += 2 * (8 - sub_layers as usize);
    }
    for (profile, level) in present {
        b.pos += usize::from(profile) * 88 + usize::from(level) * 8;
    }
    b.ue()?; // sps_seq_parameter_set_id
    if b.ue()? == 3 {
        b.flag()?; // separate_colour_plane_flag
    }
    b.ue()?; // pic_width_in_luma_samples
    b.ue()?; // pic_height_in_luma_samples
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?; // conformance window
        }
    }
    b.ue()?; // bit_depth_luma_minus8
    b.ue()?; // bit_depth_chroma_minus8
    let field = b.pos;
    let bits = b.ue()? + 4;
    Some((field, bits, b.pos))
}

/// The width in bits of the picture order count the first SPS of `au` codes. `None` when the
/// access unit carries no SPS, or one that does not read that far.
pub fn poc_lsb_bits(au: &[u8]) -> Option<u32> {
    let mut cursor = Cursor::new(au);
    while let Some(nalu) = next_nal(&mut cursor).ok()? {
        let at = cursor.position() as usize;
        let stop = at + nalu.size;
        cursor.set_position(stop as u64);
        let nal = au.get(at..stop)?;
        if (nal.first()? >> 1) & 0x3f == 33 {
            return poc_width(&unescape(nal)).map(|(_, bits, _)| bits);
        }
    }
    None
}

/// The SPS NAL with `log2_max_pic_order_cnt_lsb_minus4` = 12. Unchanged when it already is.
fn widen_sps(nal: &[u8]) -> Option<Vec<u8>> {
    let rbsp = unescape(nal);
    let (field, bits, after) = poc_width(&rbsp)?;
    if bits == WIDE_BITS {
        return Some(nal.to_vec());
    }
    let stop = last_set_bit(&rbsp)?;
    let mut w = BitWriter::default();
    w.copy(&rbsp, 0..field);
    w.ue(WIDE_BITS - 4);
    w.copy(&rbsp, after..stop);
    Some(escape(&w.finish()))
}

/// The slice's short-term set: the SPS's by index, or its own.
fn short_term_set<'a>(hdr: &'a SliceHeader, sps: &'a Sps) -> Option<&'a ShortTermRefPicSet> {
    if hdr.short_term_ref_pic_set_sps_flag {
        sps.short_term_ref_pic_set
            .get(usize::from(hdr.short_term_ref_pic_set_idx))
    } else {
        Some(&hdr.short_term_ref_pic_set)
    }
}

/// The next NAL unit the parser reads. `Ok(None)` at the end of the access unit, `Err` at a
/// NAL header cut short. A NAL of an unspecified type (48..=63) is stepped over: the parser
/// refuses its header and a decoder ignores the unit.
fn next_nal<'a>(cursor: &mut Cursor<&'a [u8]>) -> Result<Option<Nalu<'a>>, ()> {
    loop {
        let before = cursor.position();
        match Nalu::next(cursor) {
            Ok(nalu) => return Ok(Some(nalu)),
            // No start code leaves the cursor in place.
            Err(_) if cursor.position() == before => return Ok(None),
            // A refused header has its two bytes; a header cut short does not.
            Err(_) => {
                let at = cursor.position() as usize;
                cursor.get_ref().get(at..at + 2).ok_or(())?;
            }
        }
    }
}

/// Slice segment NALs in the access unit. An intra-refresh wave from NVENC codes its
/// stripe as a slice of its own, so each of its pictures has two or three.
pub fn vcl_nals(au: &[u8]) -> usize {
    let mut cursor = Cursor::new(au);
    let mut n = 0;
    while let Ok(Some(nalu)) = next_nal(&mut cursor) {
        let at = cursor.position() as usize;
        n += usize::from(au.get(at).is_some_and(|b| (b >> 1) & 0x3f < 32));
        cursor.set_position((at + nalu.size) as u64);
    }
    n
}

/// The one picture a slice predicts from, and the header bits around the list modification
/// that named it.
struct OneRef {
    /// Its entry among the short-term ones, negatives then positives, or the long-term ones.
    st: Option<usize>,
    lt: Option<usize>,
    /// From behind the long-term entries to the list modification.
    kept: Range<usize>,
    /// Behind the list modification.
    rest: usize,
}

/// `Some` for a P slice with one active reference: the picture `RefPicList0[0]` names
/// (8.3.4). `b` stands behind the long-term entries. `None` leaves the set as it came.
fn one_current(mut b: Bits, slice_type: u32, hdr: &SliceHeader, pps: &Pps) -> Option<OneRef> {
    let (sps, total) = (&pps.sps, hdr.num_pic_total_curr);
    // A picture that references itself counts in `total` and sits in neither set.
    if slice_type != 1 || total == 0 || pps.scc_extension.curr_pic_ref_enabled_flag {
        return None;
    }
    let from = b.pos;
    if sps.temporal_mvp_enabled_flag {
        b.flag()?; // slice_temporal_mvp_enabled_flag
    }
    if sps.sample_adaptive_offset_enabled_flag {
        b.flag()?; // slice_sao_luma_flag
        if sps.chroma_format_idc != 0 && !sps.separate_colour_plane_flag {
            b.flag()?; // slice_sao_chroma_flag
        }
    }
    // num_ref_idx_active_override_flag, num_ref_idx_l0_active_minus1
    let active = match b.flag()? {
        true => b.ue()?,
        false => u32::from(pps.num_ref_idx_l0_default_active_minus1),
    };
    if active != 0 {
        return None;
    }
    let kept = from..b.pos;
    // The list modification syntax exists only with more than one current picture.
    let entry = match total > 1 && pps.lists_modification_present_flag && b.flag()? {
        true => b.u(ceil_log2(total))? as usize,
        false => 0,
    };
    // RefPicListTemp0: the current short-term pictures before, then after, then long-term.
    let set = short_term_set(hdr, sps)?;
    let neg = usize::from(set.num_negative_pics);
    let after = (0..usize::from(set.num_positive_pics))
        .filter_map(|i| set.used_by_curr_pic_s1[i].then_some(neg + i));
    let st: Vec<usize> = (0..neg)
        .filter(|&i| set.used_by_curr_pic_s0[i])
        .chain(after)
        .collect();
    let lt: Vec<usize> = (0..usize::from(hdr.num_long_term_pics).min(16))
        .filter(|&i| hdr.used_by_curr_pic_lt[i])
        .collect();
    let (st, lt) = match st.get(entry) {
        Some(&i) => (Some(i), None),
        None => (None, Some(*lt.get(entry - st.len())?)),
    };
    Some(OneRef {
        st,
        lt,
        kept,
        rest: b.pos,
    })
}

/// `set` as the slice's own: the entries `keep` names, only `current` used by the picture.
fn write_short_term(
    w: &mut BitWriter,
    set: &ShortTermRefPicSet,
    sps_sets: u32,
    current: Option<usize>,
    keep: impl Fn(i32) -> bool,
) -> Option<()> {
    w.u(0, 1); // short_term_ref_pic_set_sps_flag
    if sps_sets != 0 {
        w.u(0, 1); // inter_ref_pic_set_prediction_flag
    }
    let neg = usize::from(set.num_negative_pics);
    let pos = usize::from(set.num_positive_pics);
    let s0: Vec<usize> = (0..neg).filter(|&i| keep(set.delta_poc_s0[i])).collect();
    let s1: Vec<usize> = (0..pos).filter(|&i| keep(set.delta_poc_s1[i])).collect();
    w.ue(s0.len() as u32);
    w.ue(s1.len() as u32);
    let mut prev = 0;
    for i in s0 {
        w.ue(u32::try_from(prev - set.delta_poc_s0[i] - 1).ok()?);
        w.u(u32::from(current == Some(i)), 1);
        prev = set.delta_poc_s0[i];
    }
    let mut prev = 0;
    for i in s1 {
        w.ue(u32::try_from(set.delta_poc_s1[i] - prev - 1).ok()?);
        w.u(u32::from(current == Some(neg + i)), 1);
        prev = set.delta_poc_s1[i];
    }
    Some(())
}

/// The picture a slice belongs to, as [`widen_slice`] needs it.
struct Picture<'a> {
    /// `PicOrderCntVal` of the picture and of each slice long-term entry.
    cur: i32,
    lt: Vec<i32>,
    /// POCs the decoder was fed and still holds.
    got: &'a [i32],
    /// Coded in one slice.
    single: bool,
    /// Width of the count the recoded slice codes.
    to_bits: u32,
    /// Rewrite only a set that names a picture the decoder never got.
    only_missing: bool,
}

/// One slice segment NAL with the picture's and its long-term entries' POC in `to_bits` and,
/// in a single-slice picture, one current reference ([`one_current`]) and no entry the
/// decoder never got. With `only_missing`, a set that names no such entry stays as it came.
/// A NAL that needs no change comes back borrowed.
fn widen_slice<'a>(
    nal: &'a [u8],
    nal_type: u8,
    hdr: &SliceHeader,
    pps: &Pps,
    pic: &Picture,
) -> Option<Cow<'a, [u8]>> {
    let Picture {
        cur,
        ref lt,
        got,
        single,
        to_bits,
        only_missing,
    } = *pic;
    let sps = &pps.sps;
    let old_bits = u32::from(sps.log2_max_pic_order_cnt_lsb_minus4) + 4;
    // The header ends byte-aligned behind its stop bit. That byte is never zero, so the
    // slice data behind it keeps its own escaping.
    let data_at = hdr.header_bit_size as usize / 8 + hdr.n_emulation_prevention_bytes as usize;
    let rbsp = unescape(nal.get(..data_at)?);
    let stop = last_set_bit(&rbsp)?;

    let mut b = Bits {
        data: &rbsp,
        pos: 16,
    };
    let first = b.flag()?;
    if (16..=23).contains(&nal_type) {
        b.flag()?; // no_output_of_prior_pics_flag
    }
    b.ue()?; // slice_pic_parameter_set_id
    if !first {
        if pps.dependent_slice_segments_enabled_flag {
            b.flag()?;
        }
        b.u(ceil_log2(sps.pic_size_in_ctbs_y))?; // slice_segment_address
    }
    b.u(u32::from(pps.num_extra_slice_header_bits))?;
    let slice_type = b.ue()?;
    if pps.output_flag_present_flag {
        b.flag()?;
    }
    if sps.separate_colour_plane_flag {
        b.u(2)?;
    }
    let poc_at = b.pos;
    if b.u(old_bits)? != u32::from(hdr.pic_order_cnt_lsb) {
        return None; // the walk left the parser's path
    }
    let sets = u32::from(sps.num_short_term_ref_pic_sets);
    if b.flag()? {
        if sets > 1 {
            b.u(ceil_log2(sets))?; // short_term_ref_pic_set_idx
        }
    } else if sets != 0 && b.flag()? {
        // inter_ref_pic_set_prediction_flag: a flag per entry of the SPS set it predicts
        // from and one for the delta itself, each unused one followed by use_delta_flag.
        let back = b.ue()? + 1; // delta_idx_minus1
        b.flag()?; // delta_rps_sign
        b.ue()?; // abs_delta_rps_minus1
        let from = sps
            .short_term_ref_pic_set
            .get(sets.checked_sub(back)? as usize)?;
        for _ in 0..=from.num_delta_pocs {
            if !b.flag()? {
                b.flag()?;
            }
        }
    } else {
        let (neg, pos) = (b.ue()?, b.ue()?);
        for _ in 0..(neg + pos).min(32) {
            b.ue()?; // delta_poc_sX_minus1
            b.flag()?; // used_by_curr_pic_sX_flag
        }
    }
    let lt_at = b.pos;
    let n = lt.len();
    if sps.long_term_ref_pics_present_flag {
        if b.ue()? as usize != n {
            return None;
        }
        for _ in 0..n {
            b.u(old_bits)?; // poc_lsb_lt
            b.flag()?; // used_by_curr_pic_lt_flag
            if b.flag()? {
                b.ue()?; // delta_poc_msb_cycle_lt
            }
        }
    }
    if b.pos > stop {
        return None;
    }
    let after_lt = Bits {
        data: &rbsp,
        pos: b.pos,
    };
    let one = single
        .then(|| one_current(after_lt, slice_type, hdr, pps))
        .flatten()
        .filter(|one| one.rest <= stop);
    let set = short_term_set(hdr, sps)?;
    let has = |poc: i32| got.contains(&poc);
    // A count derived wrong after a long gap names no picture right: then every entry stays.
    let sure = one.as_ref().is_some_and(|one| match (one.st, one.lt) {
        (Some(i), _) => {
            let neg = usize::from(set.num_negative_pics);
            let delta = match i.checked_sub(neg) {
                Some(after) => set.delta_poc_s1[after],
                None => set.delta_poc_s0[i],
            };
            has(cur + delta)
        }
        (None, Some(i)) => has(lt[i]),
        (None, None) => false,
    });
    let keep = |poc: i32| !sure || has(poc);
    let gone = |deltas: &[i32], n: u8| deltas[..usize::from(n)].iter().any(|d| !keep(cur + d));
    let whole = !gone(&set.delta_poc_s0, set.num_negative_pics)
        && !gone(&set.delta_poc_s1, set.num_positive_pics)
        && lt.iter().all(|&poc| keep(poc));
    let one = one.filter(|_| !whole || (!only_missing && hdr.num_pic_total_curr > 1));
    if one.is_none() && to_bits == old_bits {
        return Some(Cow::Borrowed(nal));
    }

    let wide = |poc: i32| (poc & ((1 << to_bits) - 1)) as u32;
    let mut w = BitWriter::default();
    w.copy(&rbsp, 0..poc_at);
    w.u(wide(cur), to_bits);
    match &one {
        Some(one) => write_short_term(&mut w, set, sets, one.st, |delta| keep(cur + delta))?,
        None => w.copy(&rbsp, poc_at + old_bits as usize..lt_at),
    }
    if sps.long_term_ref_pics_present_flag {
        let kept = |poc: i32| one.is_none() || keep(poc);
        w.ue(lt.iter().filter(|&&poc| kept(poc)).count() as u32);
        let mut cycles = 0i32;
        for (i, &poc) in lt.iter().enumerate().filter(|&(_, &poc)| kept(poc)) {
            w.u(wide(poc), to_bits);
            let used = one
                .as_ref()
                .map_or(hdr.used_by_curr_pic_lt[i], |one| one.lt == Some(i));
            w.u(u32::from(used), 1);
            // Whole cycles between the two; in 16 bits 0 until the count wraps.
            let cycle = (cur - poc - (wide(cur) as i32 - wide(poc) as i32)) >> to_bits;
            let step = cycle - cycles;
            // An entry coded without its msb stays so; a step back cannot be coded.
            if hdr.delta_poc_msb_present_flag[i] && step >= 0 {
                w.u(1, 1);
                w.ue(step as u32);
                cycles = cycle;
            } else {
                w.u(0, 1);
            }
        }
    }
    match one {
        // One current picture: the slice codes no list modification.
        Some(one) => {
            w.copy(&rbsp, one.kept);
            w.copy(&rbsp, one.rest..stop);
        }
        None => w.copy(&rbsp, b.pos..stop),
    }
    let mut out = escape(&w.finish());
    out.extend_from_slice(&nal[data_at..]);
    Some(Cow::Owned(out))
}

/// The RBSP stop bit: the last set bit.
fn last_set_bit(rbsp: &[u8]) -> Option<usize> {
    let byte = rbsp.iter().rposition(|&b| b != 0)?;
    Some(byte * 8 + 7 - rbsp[byte].trailing_zeros() as usize)
}

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn u(&mut self, value: u32, n: u32) {
        for i in (0..n).rev() {
            if self.bits % 8 == 0 {
                self.out.push(0);
            }
            if value >> i & 1 == 1 {
                *self.out.last_mut().expect("pushed above") |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
    }

    fn ue(&mut self, value: u32) {
        let len = 32 - (value + 1).leading_zeros();
        self.u(0, len - 1);
        self.u(value + 1, len);
    }

    fn copy(&mut self, from: &[u8], bits: std::ops::Range<usize>) {
        for bit in bits {
            self.u(u32::from(read_bit(from, bit)), 1);
        }
    }

    /// Stop bit, then zeros to the byte boundary.
    fn finish(mut self) -> Vec<u8> {
        self.u(1, 1);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        idr_slice, param_sets, param_sets_lists, synth_slice, trail_p, wpp_idr_au, wpp_offsets,
        SliceOpts, SpsOpts,
    };
    use super::*;

    /// A long-term stream's opening AU and a P picture at `poc_lsb` with one used entry.
    fn opening() -> Vec<u8> {
        let mut sps = SpsOpts::default();
        sps.long_term = true;
        let mut au = param_sets(&sps);
        au.extend(idr_slice());
        au
    }

    fn p(poc_lsb: u32, lt_lsb: u32, cycle: u32) -> Vec<u8> {
        synth_slice(&SliceOpts {
            poc_lsb,
            lt: vec![(lt_lsb, true, Some(cycle))],
            sps_long_term: true,
            num_ref_idx_l0: 1,
            ..Default::default()
        })
    }

    /// The last slice header of each AU as a decoder reads the widened stream.
    fn headers(aus: &[Vec<u8>]) -> Vec<SliceHeader> {
        headers_from(PocWidener::new(), aus)
    }

    fn headers_from(mut widener: PocWidener, aus: &[Vec<u8>]) -> Vec<SliceHeader> {
        let wide: Vec<Vec<u8>> = (aus.iter())
            .map(|au| widener.widen(au).expect("recodes"))
            .collect();
        parsed(&wide)
    }

    /// The last slice header of each AU, as a decoder that is fed `aus` reads them.
    fn parsed(aus: &[Vec<u8>]) -> Vec<SliceHeader> {
        let mut parser = Parser::default();
        aus.iter()
            .map(|wide| {
                let mut cursor = Cursor::new(wide.as_slice());
                let mut last = None;
                while let Ok(nalu) = Nalu::next(&mut cursor) {
                    let end = cursor.position() as usize + nalu.size;
                    let kind = (wide[cursor.position() as usize] >> 1) & 0x3f;
                    match kind {
                        33 => drop(parser.parse_sps(&nalu).unwrap()),
                        34 => drop(parser.parse_pps(&nalu).unwrap()),
                        0..=21 => last = Some(parser.parse_slice_header(nalu).unwrap().header),
                        _ => {}
                    }
                    cursor.set_position(end as u64);
                }
                last.expect("a slice")
            })
            .collect()
    }

    #[test]
    fn a_long_term_entry_behind_the_wrap_stays_in_the_current_cycle() {
        // 4-bit lsb: picture 16 codes lsb 0 and reaches the IDR one cycle back.
        let mut aus = vec![opening()];
        aus.extend((1..16).map(|i| p(i, 0, 0)));
        aus.push(p(0, 0, 1));
        let hdr = headers(&aus).pop().unwrap();
        assert_eq!(hdr.pic_order_cnt_lsb, 16);
        assert_eq!(hdr.poc_lsb_lt[0], 0);
        assert!(hdr.delta_poc_msb_present_flag[0]);
        assert_eq!(hdr.delta_poc_msb_cycle_lt[0], 0);
        assert!(hdr.used_by_curr_pic_lt[0]);
    }

    #[test]
    fn a_picture_after_a_long_gap_takes_the_poc_its_reference_needs() {
        // Pictures 2..=24 are lost. Picture 25 codes lsb 9: 8.3.1 alone reads POC 9.
        let aus = vec![opening(), p(1, 0, 0), p(9, 0, 1)];
        let hdr = headers(&aus).pop().unwrap();
        assert_eq!(hdr.pic_order_cnt_lsb, 25);
        assert_eq!(hdr.poc_lsb_lt[0], 0);
    }

    /// AMF's shape, `n` pictures: a 4-bit count, every 32nd picture kept as a long-term one,
    /// the newest two of them in every set, each picture predicting from the one before it.
    /// Picture `anchor` predicts from the long-term picture `from` instead.
    fn amf_shape(n: u32, anchor: u32, from: u32) -> Vec<Vec<u8>> {
        let mut aus = vec![opening()];
        aus.extend((1..n).map(|i| {
            let newest = (i - 1) / 32 * 32;
            // Whole 4-bit cycles back to each kept picture; all of them code lsb 0.
            let cycle = |mark: u32| (i - mark) / 16;
            let mut lt = vec![(0, i == anchor && from == newest, Some(cycle(newest)))];
            if let Some(older) = newest.checked_sub(32) {
                let step = cycle(older) - cycle(newest);
                lt.push((0, i == anchor && from == older, Some(step)));
            }
            synth_slice(&SliceOpts {
                poc_lsb: i % 16,
                neg: if i == anchor { vec![] } else { vec![(0, true)] },
                lt,
                sps_long_term: true,
                num_ref_idx_l0: 1,
                ..Default::default()
            })
        }));
        aus
    }

    /// What a decoder derives for each picture it is fed, in a count `bits` wide (8.3.1 and
    /// 8.3.2): its `PicOrderCntVal`, and that of the long-term picture it predicts from.
    fn derived(aus: &[Vec<u8>], bits: u32) -> Vec<(i32, Option<i32>)> {
        let (max, mut prev) = (1i32 << bits, 0i32);
        parsed(aus)
            .iter()
            .map(|hdr| {
                let lsb = i32::from(hdr.pic_order_cnt_lsb);
                let prev_lsb = prev & (max - 1);
                let msb = prev - prev_lsb;
                prev = lsb
                    + if lsb < prev_lsb && prev_lsb - lsb >= max / 2 {
                        msb + max
                    } else if lsb > prev_lsb && lsb - prev_lsb > max / 2 {
                        msb - max
                    } else {
                        msb
                    };
                let used = long_term_pocs(hdr, prev, bits, &[])
                    .into_iter()
                    .zip(hdr.used_by_curr_pic_lt)
                    .find_map(|(poc, used)| used.then_some(poc));
                (prev, used)
            })
            .collect()
    }

    /// A decoder that missed the pictures before a repair frame derives the frame's count
    /// from the last picture it got. In 4 bits that is wrong from 8 missed pictures on, and
    /// the frame's reference with it. The host recodes every picture, so the wide stream is
    /// cut the same way.
    #[test]
    fn a_repair_frame_behind_any_gap_finds_its_reference_in_the_wide_count() {
        // The older of the two kept pictures: a loss of 40 reaches past the newer one.
        let (anchor, from) = (95u32, 32u32);
        let narrow = amf_shape(120, anchor, from);
        let mut widener = PocWidener::new();
        let wide: Vec<Vec<u8>> = (narrow.iter())
            .map(|au| widener.widen(au).expect("recodes"))
            .collect();
        let repair = |aus: &[Vec<u8>], bits, gap: u32| {
            let mut fed = aus.to_vec();
            fed.drain((anchor - gap) as usize..anchor as usize);
            derived(&fed, bits)[(anchor - gap) as usize]
        };
        let right = (anchor as i32, Some(from as i32));
        for gap in [0, 1, 7, 8, 9, 16, 23, 40] {
            assert_eq!(repair(&wide, WIDE_BITS, gap), right, "{gap} missed");
            let narrow_is_right = repair(&narrow, 4, gap) == right;
            assert_eq!(narrow_is_right, gap <= 7, "{gap} missed, 4 bits");
        }
    }

    /// No keyframe at the 16-bit wrap: every picture keeps its count, and a repair frame
    /// behind the wrap, with pictures missed across it, finds a reference from before it.
    #[test]
    fn the_wide_count_wraps_without_a_keyframe() {
        let (anchor, from) = (65_540u32, 65_504u32);
        let mut widener = PocWidener::new();
        let wide: Vec<Vec<u8>> = amf_shape(65_600, anchor, from)
            .iter()
            .map(|au| widener.widen(au).expect("recodes"))
            .collect();
        let pocs = derived(&wide, WIDE_BITS);
        assert!(pocs.iter().map(|p| p.0).eq(0..65_600));
        assert_eq!(pocs[anchor as usize].1, Some(from as i32));
        let mut fed = wide;
        fed.drain(65_520..anchor as usize);
        assert_eq!(
            derived(&fed, WIDE_BITS)[65_520],
            (anchor as i32, Some(from as i32))
        );
    }

    /// An x265 stream with a 4-bit count, whole: the wide stream plans to the same counts and
    /// the same references, and no picture misses one.
    #[test]
    fn a_wide_stream_plans_like_the_stream_it_came_from() {
        use super::super::H265Planner;
        let stream = include_bytes!("../../tests/vectors/x265-poc4.h265");
        // One slice a picture: an access unit ends behind its slice NAL.
        let mut cursor = Cursor::new(&stream[..]);
        let mut ends = vec![0];
        while let Ok(nalu) = Nalu::next(&mut cursor) {
            let at = cursor.position() as usize;
            if stream[at] >> 1 & 0x3f < 32 {
                ends.push(at + nalu.size);
            }
            cursor.set_position((at + nalu.size) as u64);
        }
        assert_eq!(ends.len(), 49, "48 pictures, past two wraps of 4 bits");
        let facts = |planner: &mut H265Planner, au: &[u8]| {
            let plan = planner.plan_au(au).expect("plans");
            assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
            let refs: Vec<i32> = (plan.slices[0].ref_list0.iter())
                .map(|r| r.pic_order_cnt)
                .collect();
            (plan.picture.pic_order_cnt, refs)
        };
        let mut widener = PocWidener::new();
        let (mut narrow, mut wide) = (H265Planner::new(), H265Planner::new());
        for au in ends.windows(2).map(|w| &stream[w[0]..w[1]]) {
            let recoded = widener.widen(au).expect("recodes");
            assert_ne!(recoded, au, "every picture codes the count");
            assert_eq!(facts(&mut narrow, au), facts(&mut wide, &recoded));
        }
    }

    #[test]
    fn the_count_width_is_read_from_the_sps() {
        assert_eq!(poc_lsb_bits(&opening()), Some(4));
        let wide = PocWidener::new().widen(&opening()).expect("recodes");
        assert_eq!(poc_lsb_bits(&wide), Some(WIDE_BITS));
        assert_eq!(poc_lsb_bits(&p(1, 0, 0)), None, "no SPS in a P picture");
    }

    /// The second picture stays in every set. One that slides out in time asks for nothing.
    #[test]
    fn a_picture_held_too_long_asks_for_one_keyframe() {
        let asked = |held_back: fn(u32) -> u32| {
            let mut widener = PocWidener::new();
            widener.widen(&opening()).expect("recodes");
            let mut ask = |i: u32| {
                let au = synth_slice(&SliceOpts {
                    poc_lsb: i % 16,
                    neg: vec![(held_back(i) - 1, true)],
                    sps_long_term: true,
                    ..Default::default()
                });
                widener.widen(&au).expect("recodes");
                widener.refresh_due()
            };
            (2..30_000).filter(|&i| ask(i)).collect::<Vec<_>>()
        };
        assert_eq!(asked(|i| i - 1), [1 + OLDEST_HELD as u32]);
        assert!(asked(|_| 1).is_empty());
    }

    /// A slice whose short-term set is predicted from the SPS's, as QSV codes the pictures
    /// behind a recovery frame, recodes and keeps its set and its long-term entry.
    #[test]
    fn a_slice_set_predicted_from_the_sps_recodes() {
        let mut sps = SpsOpts::default();
        sps.long_term = true;
        sps.chained_inter_rps = Some((2, 0));
        let mut opening = param_sets(&sps);
        opening.extend(idr_slice());
        // The SPS set {-1, -2} one picture earlier: -2 and -3 dropped, the delta -1 used.
        let predicted = |poc_lsb, lt| {
            synth_slice(&SliceOpts {
                poc_lsb,
                inter_rps: Some(vec![(false, false), (false, false), (true, true)]),
                lt,
                sps_long_term: true,
                num_ref_idx_l0: 1,
                ..Default::default()
            })
        };
        let aus = vec![
            opening,
            predicted(1, vec![]),
            predicted(2, vec![(0, false, None)]),
        ];
        let hdr = headers(&aus).pop().unwrap();
        assert_eq!(hdr.pic_order_cnt_lsb, 2);
        let set = &hdr.short_term_ref_pic_set;
        assert!(set.inter_ref_pic_set_prediction_flag);
        assert_eq!((set.num_negative_pics, set.delta_poc_s0[0]), (1, -1));
        assert_eq!((hdr.num_long_term_pics, hdr.poc_lsb_lt[0]), (1, 0));
        assert!(!hdr.used_by_curr_pic_lt[0]);
    }

    /// NVENC's shape: the long-term picture marked current beside the short-term one, one
    /// active reference. The recode leaves current the picture the slice predicts from, by
    /// list order or by the list modification, and a picture in two slices keeps its set.
    #[test]
    fn a_slice_keeps_only_the_picture_it_predicts_from_current() {
        let mut sps = SpsOpts::default();
        sps.long_term = true;
        let mut opening = param_sets_lists(&sps);
        opening.extend(idr_slice());
        let p = |poc_lsb, neg: &[(u32, bool)], lt: &[(u32, bool, Option<u32>)], entry| {
            synth_slice(&SliceOpts {
                poc_lsb,
                neg: neg.to_vec(),
                lt: lt.to_vec(),
                sps_long_term: true,
                num_ref_idx_l0: 1,
                pps_lists_modification: true,
                list_entry_l0: entry,
                ..Default::default()
            })
        };
        let idr = [(0, true, None)];
        let mut two_slices = p(4, &[(0, true)], &idr, None);
        two_slices.extend(p(4, &[(0, true)], &idr, None));
        let aus = vec![
            opening,
            p(1, &[(0, true)], &[], None),
            p(2, &[(0, true)], &idr, None),
            p(3, &[(0, true), (0, false)], &idr, Some(1)),
            two_slices,
        ];
        // (short-term entries current, the long-term entry current, NumPicTotalCurr)
        let current = |h: &SliceHeader| {
            let set = &h.short_term_ref_pic_set;
            let st = set.used_by_curr_pic_s0[..usize::from(set.num_negative_pics)].to_vec();
            (st, h.used_by_curr_pic_lt[0], h.num_pic_total_curr)
        };
        let h = headers(&aus);
        assert_eq!(current(&h[1]), (vec![true], false, 1), "one already");
        assert_eq!(
            current(&h[2]),
            (vec![true], false, 1),
            "first in list order"
        );
        assert_eq!(
            current(&h[3]),
            (vec![false, false], true, 1),
            "the list's entry"
        );
        assert_eq!(current(&h[4]), (vec![true], true, 2), "two slices");
        assert_eq!((h[3].pic_order_cnt_lsb, h[3].poc_lsb_lt[0]), (3, 0));
    }

    /// Picture 2 never reached the decoder, and NVENC names it in every later set. The
    /// recoded sets name fed pictures alone, the kept long-term one included, in either
    /// count width.
    #[test]
    fn a_picture_never_fed_leaves_every_set() {
        let mut sps = SpsOpts::default();
        sps.long_term = true;
        let mut opening = param_sets_lists(&sps);
        opening.extend(idr_slice());
        let p = |poc_lsb, neg: &[(u32, bool)], lt: &[(u32, bool, Option<u32>)], entry| {
            synth_slice(&SliceOpts {
                poc_lsb,
                neg: neg.to_vec(),
                lt: lt.to_vec(),
                sps_long_term: true,
                num_ref_idx_l0: 1,
                pps_lists_modification: true,
                list_entry_l0: entry,
                ..Default::default()
            })
        };
        let lost = (2, true, None);
        let aus = [
            opening,
            p(1, &[(0, true)], &[], None),
            // The anchor predicts from 1; 2 is its short-term neighbour.
            p(3, &[(0, true), (0, false)], &[(0, true, None)], Some(1)),
            p(4, &[(0, true)], &[(0, false, None), lost], None),
            p(5, &[(0, true)], &[lost], None),
        ];
        for widener in [PocWidener::new(), PocWidener::keeping_count()] {
            let sets: Vec<(Vec<i32>, Vec<u32>, u32)> = headers_from(widener, &aus)[1..]
                .iter()
                .map(|h| {
                    let set = &h.short_term_ref_pic_set;
                    (
                        set.delta_poc_s0[..usize::from(set.num_negative_pics)].to_vec(),
                        h.poc_lsb_lt[..usize::from(h.num_long_term_pics)].to_vec(),
                        h.num_pic_total_curr,
                    )
                })
                .collect();
            assert_eq!(
                sets,
                [
                    (vec![-1], vec![], 1),
                    (vec![-2], vec![0], 1),
                    (vec![-1], vec![0], 1),
                    (vec![-1], vec![], 1),
                ]
            );
        }
    }

    /// With the count kept, a set that is one fed picture already passes byte for byte, the
    /// parameter sets with it, and no keyframe is ever due.
    #[test]
    fn a_kept_count_touches_nothing_else() {
        let mut widener = PocWidener::keeping_count();
        for au in [opening(), p(1, 0, 0), p(2, 0, 0)] {
            assert_eq!(widener.widen(&au).expect("recodes"), au);
        }
        widener.cur = REFRESH_AT;
        assert!(!widener.refresh_due());
    }

    #[test]
    fn repair_borrows_complete_sets_and_removes_only_missing_references() {
        let mut opening = param_sets(&SpsOpts::default());
        opening.extend(idr_slice());
        let mut repair = PocWidener::repairing_missing();
        let mut planner = super::super::H265Planner::new();
        let aus = [
            opening,
            trail_p(1, &[(0, true)], 1),
            trail_p(2, &[(0, true), (0, true)], 1),
            trail_p(3, &[(0, true)], 1),
        ];
        for au in &aus {
            assert!(matches!(repair.recode(au), Some(Cow::Borrowed(_))));
            assert!(planner.plan_au(au).unwrap().warnings.is_empty());
        }
        // POC 1 was retired. POC 4 names it, but predicts only from POC 3.
        let au = trail_p(4, &[(0, true), (0, true), (0, true)], 1);
        let repaired = repair.recode(&au).expect("recodes");
        assert!(matches!(repaired, Cow::Owned(_)));
        let plan = planner.plan_au(&repaired).unwrap();
        assert!(plan.warnings.is_empty());
        assert_eq!(plan.slices[0].ref_list0[0].pic_order_cnt, 3);
        assert_eq!(plan.rps.st_curr_before.len(), 1);
        let next = trail_p(5, &[(0, true)], 1);
        assert!(matches!(repair.recode(&next), Some(Cow::Borrowed(_))));
        assert!(planner.plan_au(&next).unwrap().warnings.is_empty());
    }

    #[test]
    fn a_missing_reference_repair_preserves_the_single_current_header() {
        let mut opening = param_sets_lists(&SpsOpts::default());
        opening.extend(idr_slice());
        let mut repair = PocWidener::repairing_missing();
        for au in [
            opening,
            trail_p(1, &[(0, true)], 1),
            trail_p(2, &[(0, true)], 1),
        ] {
            assert!(matches!(repair.recode(&au), Some(Cow::Borrowed(_))));
        }
        let au = trail_p(3, &[(0, true), (1, false)], 1);
        let repaired = repair.recode(&au).expect("recodes");
        assert_eq!(repaired.as_ref(), trail_p(3, &[(0, true)], 1).as_slice());
    }

    #[test]
    fn a_malformed_nal_tail_reports_parse_failure() {
        let mut opening = param_sets(&SpsOpts::default());
        opening.extend(idr_slice());
        let mut repair = PocWidener::repairing_missing();
        assert!(repair.recode(&opening).is_some());
        let mut valid = trail_p(1, &[(0, true)], 1);
        valid.extend([0, 0]);
        assert!(matches!(repair.recode(&valid), Some(Cow::Borrowed(_))));
        let mut au = trail_p(2, &[(0, true)], 1);
        au.extend([0, 0, 0, 1, 2]);
        assert!(repair.recode(&au).is_none());
    }

    /// A NAL of an unspecified type stays where it is, and the slice between two of them is
    /// still repaired and counted.
    #[test]
    fn a_nal_of_an_unspecified_type_is_stepped_over() {
        let mut opening = param_sets_lists(&SpsOpts::default());
        opening.extend(idr_slice());
        let mut repair = PocWidener::repairing_missing();
        for au in [
            opening,
            trail_p(1, &[(0, true)], 1),
            trail_p(2, &[(0, true)], 1),
        ] {
            assert!(repair.recode(&au).is_some());
        }
        let unspecified = [0, 0, 1, 62 << 1, 1, 0xaa, 0x80];
        let around = |slice: Vec<u8>| [&unspecified[..], &slice, &unspecified].concat();
        let au = around(trail_p(3, &[(0, true), (1, false)], 1));
        assert_eq!(vcl_nals(&au), 1);
        let repaired = repair.recode(&au).expect("recodes");
        assert_eq!(repaired.as_ref(), around(trail_p(3, &[(0, true)], 1)));
    }

    /// The header bits after the widened POC, entry points included, and the slice data
    /// come through bit for bit.
    #[test]
    fn a_wpp_slice_keeps_its_entry_points_and_data() {
        let data = [0xa5, 0x5a, 0xc3, 0x3c];
        let mut p = synth_slice(&SliceOpts {
            poc_lsb: 1,
            neg: vec![(0, true)],
            entry_points: Some(wpp_offsets()),
            ..Default::default()
        });
        p.extend(data);
        let aus = [wpp_idr_au(), p];
        let hdr = headers(&aus).pop().unwrap();
        assert_eq!(hdr.pic_order_cnt_lsb, 1);
        assert_eq!(hdr.entry_point_offset_minus1[..], wpp_offsets()[..]);
        let mut widener = PocWidener::new();
        widener.widen(&aus[0]).expect("recodes");
        assert!(widener.widen(&aus[1]).expect("recodes").ends_with(&data));
    }

    /// Parameter sets around a picture are no slices; each slice NAL of a wave picture is.
    #[test]
    fn a_picture_counts_its_slice_nals() {
        assert_eq!(vcl_nals(&opening()), 1);
        let wave: Vec<u8> = (0..3).flat_map(|_| p(1, 0, 0)).collect();
        assert_eq!(vcl_nals(&wave), 3);
    }

    /// An end-of-sequence or end-of-bitstream NAL is its two header bytes. One whose second
    /// byte is zero, with a start code right behind it, passes through byte for byte: the
    /// next NAL starts after it, never inside it.
    #[test]
    fn a_start_code_right_behind_an_end_nal_starts_after_it() {
        for end_nal in [0x48u8, 0x4A] {
            let mut au = opening();
            au.extend([0, 0, 1, end_nal, 0x00]);
            au.extend([0, 0, 1, 0x4A, 0x01]);
            let wide = PocWidener::new().widen(&au).expect("recodes");
            assert!(wide.ends_with(&[0, 0, 1, end_nal, 0x00, 0, 0, 1, 0x4A, 0x01]));
        }
    }

    /// Replays a host AU dump (`PF_HEVC_DUMP`, `[u32 len][u64 pts][u8 key][bytes]` chunks)
    /// and writes the widened Annex B stream to `PF_HEVC_OUT`.
    #[test]
    #[ignore = "needs PF_HEVC_DUMP and PF_HEVC_OUT"]
    fn a_host_dump_recodes_whole() {
        let dump = std::fs::read(std::env::var("PF_HEVC_DUMP").unwrap()).unwrap();
        let mut widener = PocWidener::new();
        let (mut out, mut at, mut aus) = (Vec::new(), 0usize, 0u32);
        while at + 13 <= dump.len() {
            let len = u32::from_le_bytes(dump[at..at + 4].try_into().unwrap()) as usize;
            let au = &dump[at + 13..at + 13 + len];
            out.extend(
                widener
                    .widen(au)
                    .unwrap_or_else(|| panic!("AU {aus} recodes")),
            );
            at += 13 + len;
            aus += 1;
        }
        std::fs::write(std::env::var("PF_HEVC_OUT").unwrap(), out).unwrap();
        println!("{aus} access units");
    }
}

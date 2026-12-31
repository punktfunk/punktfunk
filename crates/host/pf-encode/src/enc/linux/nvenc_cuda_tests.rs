use super::*;
use crate::max_forced_split_mode;
use crate::nvenc_core::{cached_split_verdict, slice_offsets_len, BitstreamLock};
use crate::test_dmabuf::{
    assert_edge_is_straight, decode_first, edge_frame, LinearDmabuf, ODD_H, ODD_W,
};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use pf_zerocopy::cuda::{DeviceBuffer, PlaneLayout};

/// A driver that accepts every call and encodes nothing.
#[cfg(test)]
mod stub {
    use super::*;

    macro_rules! accept {
        ($($name:ident($($arg:ty),*);)*) => {$(
            unsafe extern "C" fn $name($(_: $arg),*) -> nv::NVENCSTATUS {
                nv::NVENCSTATUS::NV_ENC_SUCCESS
            }
        )*};
    }
    accept! {
        init(*mut c_void, *mut nv::NV_ENC_INITIALIZE_PARAMS);
        reconfigure(*mut c_void, *mut nv::NV_ENC_RECONFIGURE_PARAMS);
        destroy(*mut c_void);
        caps(*mut c_void, nv::GUID, *mut nv::NV_ENC_CAPS_PARAM, *mut core::ffi::c_int);
        guid_count(*mut c_void, *mut u32);
        guids(*mut c_void, *mut nv::GUID, u32, *mut u32);
        preset(
            *mut c_void, nv::GUID, nv::GUID, nv::NV_ENC_TUNING_INFO, *mut nv::NV_ENC_PRESET_CONFIG
        );
        create_bitstream(*mut c_void, *mut nv::NV_ENC_CREATE_BITSTREAM_BUFFER);
        release(*mut c_void, *mut c_void);
        lock(*mut c_void, *mut nv::NV_ENC_LOCK_BITSTREAM);
        register(*mut c_void, *mut nv::NV_ENC_REGISTER_RESOURCE);
        map(*mut c_void, *mut nv::NV_ENC_MAP_INPUT_RESOURCE);
        picture(*mut c_void, *mut nv::NV_ENC_PIC_PARAMS);
        invalidate(*mut c_void, u64);
        streams(*mut c_void, *mut c_void, *mut c_void);
    }

    unsafe extern "C" fn open(
        _: *mut nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
        out: *mut *mut c_void,
    ) -> nv::NVENCSTATUS {
        // SAFETY: the session passes a live out-param.
        unsafe { out.write(ptr::NonNull::dangling().as_ptr()) };
        nv::NVENCSTATUS::NV_ENC_SUCCESS
    }

    static API: EncodeApi = EncodeApi {
        open_encode_session_ex: open,
        initialize_encoder: init,
        reconfigure_encoder: reconfigure,
        destroy_encoder: destroy,
        get_encode_caps: caps,
        get_encode_guid_count: guid_count,
        get_encode_guids: guids,
        get_encode_preset_config_ex: preset,
        create_bitstream_buffer: create_bitstream,
        destroy_bitstream_buffer: release,
        lock_bitstream: lock,
        unlock_bitstream: release,
        register_resource: register,
        unregister_resource: release,
        map_input_resource: map,
        unmap_input_resource: release,
        encode_picture: picture,
        invalidate_ref_frames: invalidate,
        set_io_cuda_streams: streams,
    };

    /// A retrieve thread that has every access unit at once.
    fn instant(_: usize, jobs: mpsc::Receiver<RetrieveJob>, done: DoneTx) {
        for job in jobs {
            let result = Ok((vec![0; 4], false, 29));
            let _ = done.send(RetrieveDone { bs: job.bs, result });
        }
    }

    /// An encoder that has opened no session.
    pub(super) fn closed(facts: Facts) -> NvencCudaEncoder {
        let s = NvSession::new(&API, Codec::H265, 128, 128, 60, 1_000_000, 1);
        NvencCudaEncoder::around(s, facts)
    }

    /// An encoder with its session open and pipelined. [`close`] it before it drops: the shell's
    /// teardown calls the real driver.
    pub(super) fn pipelined() -> NvencCudaEncoder {
        let mut enc = closed(session_facts(8, false));
        let target = OpenTarget {
            device_type: nv::NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
            device: ptr::null_mut(),
        };
        // SAFETY: the session is closed, and the stub reads no device.
        unsafe { enc.s.open(target, 0) }.expect("open on the stub");
        enc.s.create_bitstreams().expect("stub bitstreams");
        enc.s.start_retrieve("stub-out", instant).expect("retrieve");
        enc.s.finish_open();
        enc
    }

    pub(super) fn close(enc: &mut NvencCudaEncoder) {
        assert!(
            enc.s.stop_within(RETRIEVE_STOP_LIMIT),
            "the retrieve thread left"
        );
        enc.s.close(|_| {});
    }

    pub(super) fn encode(enc: &mut NvencCudaEncoder, pts_ns: u64) {
        let input = EncodeInput {
            reg: ptr::null_mut(),
            pitch: 0,
            event: ptr::null_mut(),
            pts_ns,
            hold: None,
        };
        // SAFETY: the session is open on the stub driver, which reads none of its arguments.
        unsafe { enc.s.encode(input) }.expect("the stub takes every picture");
    }
}

/// A pipelined session at its cap refuses the next frame until a poll takes an access unit, so
/// the caller never waits inside `submit`.
#[test]
fn a_full_pipeline_refuses_the_next_submit() {
    let mut enc = stub::pipelined();
    for i in 0..async_inflight_cap() {
        assert!(enc.can_submit(), "room for encode {i}");
        stub::encode(&mut enc, i as u64);
    }
    assert!(!enc.can_submit(), "the cap is reached");
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while enc.poll().expect("poll").is_none() {
        assert!(std::time::Instant::now() < limit, "no access unit");
        std::thread::yield_now();
    }
    assert!(enc.can_submit(), "an access unit left");
    assert_eq!(enc.last_avg_qp(), Some(29), "its quantizer came with it");
    stub::close(&mut enc);
}

/// Each worker start that fails counts once against the capture, however many frames pass before
/// the next start. The third moves the capture off the raw lane, to one that draws the pointer.
#[test]
fn a_worker_that_never_starts_ends_the_raw_lane() {
    let mut enc = stub::closed(session_facts(8, false));
    let d = DmabufFrame {
        fd: std::fs::File::open("/dev/null").expect("a file").into(),
        fourcc: u32::from_le_bytes(*b"XR24"),
        modifier: 0,
        plane1: None,
        offset: 0,
        stride: 512,
        hold: None,
        health: pf_zerocopy::zero_copy_health(0x500c),
        rebuild: Default::default(),
    };
    for start in 1..=3 {
        enc.starting = Some(Err(anyhow!("no importer")));
        for _ in 0..4 {
            assert!(!enc.worker_up(&d));
        }
        let rebuild = d.rebuild.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(rebuild, start == 3, "after {start} failed starts");
    }
    assert!(!d.health.ladder().nvenc_raw_ok());
}

/// A session that scales refuses a producer's P010 for good and keeps its raw lane: the capture
/// comes back with packed 10-bit RGB, not on the slower import.
#[test]
fn a_reframing_session_turns_p010_away_without_closing_the_raw_lane() {
    let mut enc = stub::closed(Facts {
        raw_wanted: true,
        ..session_facts(10, true)
    });
    enc.reframe = Some(NvReframe {
        crop: [0, 0, 256, 256],
        out: (128, 128),
        src: (0, 0),
        staging: Vec::new(),
    });
    let d = DmabufFrame {
        fd: std::fs::File::open("/dev/null").expect("a file").into(),
        fourcc: u32::from_le_bytes(*b"P010"),
        modifier: 0,
        plane1: Some((512 * 256, 512)),
        offset: 0,
        stride: 512,
        hold: None,
        health: pf_zerocopy::zero_copy_health(0x5008),
        rebuild: Default::default(),
    };
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: 256,
        height: 256,
        pts_ns: 0,
        format: PixelFormat::P010,
        payload: FramePayload::Cpu(Vec::new()),
        cursor: None,
    };
    assert!(enc.ensure_session(&frame, Source::Dmabuf(&d)).is_err());
    let ladder = d.health.ladder();
    assert!(ladder.refused(pf_zerocopy::Refusal::Planar));
    assert!(ladder.nvenc_raw_ok(), "the raw lane stays");
    assert!(d.rebuild.load(std::sync::atomic::Ordering::Relaxed));
}

/// A 4:4:4 session encodes 4:2:0 from a subsampled input and is back at 4:4:4 with the next
/// full-chroma one.
#[test]
fn a_subsampled_input_does_not_end_the_444_ask() {
    use nv::NV_ENC_BUFFER_FORMAT as N;
    let mut enc = stub::closed(session_facts(8, false));
    enc.chroma_444_asked = true;
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: 128,
        height: 128,
        pts_ns: 0,
        format: PixelFormat::Nv12,
        payload: FramePayload::Cpu(Vec::new()),
        cursor: None,
    };
    for (fmt, full) in [
        (N::NV_ENC_BUFFER_FORMAT_YUV444, true),
        (N::NV_ENC_BUFFER_FORMAT_NV12, false),
        (N::NV_ENC_BUFFER_FORMAT_ARGB, true),
    ] {
        enc.take_input_format(&frame, fmt);
        assert_eq!(enc.caps().chroma_444, full, "{fmt:?}");
    }
}

/// A 10-bit input ends the session on a card that has no 10-bit encode for its codec.
#[test]
fn a_ten_bit_input_needs_a_ten_bit_encoder() {
    let refused = check_depth(10, false, Codec::H264).expect_err("no 10-bit H.264");
    assert!(refused
        .downcast_ref::<crate::TerminalEncoderError>()
        .is_some());
    assert!(check_depth(10, true, Codec::H265).is_ok());
    assert!(check_depth(8, false, Codec::H264).is_ok());
}

/// The encodes in flight at a rebuild inside a submit still reach the host, in order, once the
/// session they ran on is gone. A reset drops them, as the host does with the frames it is owed.
#[test]
fn a_rebuild_keeps_the_encodes_in_flight() {
    for reset in [false, true] {
        let mut enc = stub::pipelined();
        stub::encode(&mut enc, 7);
        stub::encode(&mut enc, 8);
        enc.finish_in_flight().expect("finish on the stub");
        assert!(enc.s.pending().is_empty(), "nothing is in flight");
        stub::close(&mut enc);
        if reset {
            assert!(enc.reset());
        }
        let mut pts = Vec::new();
        while let Some(au) = enc.poll().expect("poll") {
            pts.push(au.pts_ns);
        }
        assert_eq!(pts, if reset { vec![] } else { vec![7, 8] });
    }
}

/// A pass under the encode in flight, `age` after its submit, on a tiled capture.
fn pass_due(id: u64, age: std::time::Duration) -> (Latch, std::time::Instant) {
    let latch = Latch {
        health: pf_zerocopy::zero_copy_health(id),
        modifier: 0x0300_0000_0000_0014,
        rebuild: Default::default(),
    };
    let submitted = std::time::Instant::now().checked_sub(age);
    (latch, submitted.expect("the clock is past the age"))
}

/// A pass that never lands fails the poll before the bitstream lock, within the session's stall
/// window, and its capture leaves the raw lane. A pass that landed, or failed, is asked for once.
#[test]
fn a_pass_that_never_lands_fails_the_poll() {
    let mut enc = stub::closed(session_facts(8, false));
    assert_eq!(enc.pass_wait(), PASS_LIMIT, "the lock would wait as long");
    for (id, answer) in [(0x5005, Ok(false)), (0x5009, Err(anyhow!("driver gone")))] {
        let due = pass_due(id, PASS_LIMIT);
        let rebuild = due.0.rebuild.clone();
        enc.pass_due = Some(due);
        assert!(enc.await_pass(PASS_LIMIT, |_| answer).is_err());
        assert!(
            rebuild.load(std::sync::atomic::Ordering::Relaxed),
            "one lost tiled pass takes the capture off the raw lane"
        );
        let again = enc.await_pass(PASS_LIMIT, |_| bail!("no pass is due"));
        assert!(again.is_ok());
    }
}

/// A poll of a session with a retrieve thread looks at the pass and never waits for it. A pass
/// still out stays due, one that landed is done with, and one past the limit fails the poll.
#[test]
fn a_pipelined_poll_never_waits_for_a_pass() {
    let mut enc = stub::pipelined();
    assert!(enc.pass_wait().is_zero());
    for (id, age, landed, due, ok) in [
        (0x5006, std::time::Duration::ZERO, false, true, true),
        (0x500a, std::time::Duration::ZERO, true, false, true),
        (0x500b, PASS_LIMIT, false, false, false),
    ] {
        let pass = pass_due(id, age);
        let rebuild = pass.0.rebuild.clone();
        enc.pass_due = Some(pass);
        let polled = enc.await_pass(enc.pass_wait(), |wait| {
            assert!(wait.is_zero());
            Ok(landed)
        });
        assert_eq!((enc.pass_due.is_some(), polled.is_ok()), (due, ok));
        let rejected = rebuild.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(rejected, !ok, "only a lost pass counts against the capture");
    }
    stub::close(&mut enc);
}

#[test]
fn raw_source_hold_is_cloned_for_the_pending_encode() {
    let hold: pf_frame::FrameHold = std::sync::Arc::new(());
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: 64,
        height: 64,
        pts_ns: 0,
        format: PixelFormat::Bgrx,
        payload: FramePayload::Dmabuf(pf_frame::DmabufFrame {
            fd: std::fs::File::open("/dev/null").unwrap().into(),
            fourcc: u32::from_le_bytes(*b"XR24"),
            modifier: 0,
            plane1: None,
            offset: 0,
            stride: 256,
            hold: Some(hold.clone()),
            health: pf_zerocopy::zero_copy_health(0x5001),
            rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        cursor: None,
    };
    let pending = source_hold(&frame).expect("raw frame hold");
    assert_eq!(std::sync::Arc::strong_count(&hold), 3);
    drop(pending);
    assert_eq!(std::sync::Arc::strong_count(&hold), 2);
}

/// A producer NV12 buffer with a zero stride is left to the worker, not divided by.
#[test]
fn a_zero_stride_nv12_buffer_is_not_read_in_place() {
    let frame = |stride| CapturedFrame {
        provenance: Default::default(),
        width: 64,
        height: 64,
        pts_ns: 0,
        format: PixelFormat::Nv12,
        payload: FramePayload::Dmabuf(pf_frame::DmabufFrame {
            fd: std::fs::File::open("/dev/null").unwrap().into(),
            fourcc: u32::from_le_bytes(*b"NV12"),
            modifier: 0,
            plane1: Some((stride * 64, stride)),
            offset: 0,
            stride,
            hold: None,
            health: pf_zerocopy::zero_copy_health(0x5001),
            rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        cursor: None,
    };
    for (stride, in_place) in [(0, false), (64, true)] {
        let f = frame(stride);
        let FramePayload::Dmabuf(d) = &f.payload else {
            unreachable!()
        };
        assert_eq!(direct_span(&f, d).is_some(), in_place, "stride {stride}");
    }
}

/// A one-block planar frame takes the driver's chroma offset only in a buffer that has the
/// driver's pitch and holds the layout. 1920×1080 on NVIDIA: chroma at 2 MiB, not row 1080.
#[test]
fn a_one_block_frame_reads_chroma_where_the_driver_put_it() {
    let driver = Some([(0, 1920), (2_097_152, 1920)]);
    let below_luma = (1920 * 1080, 1920);
    let image_len = 2_097_152 + 1920 * 540;
    for (planes, stride, len, want, why) in [
        (
            driver,
            1920,
            image_len,
            (2_097_152, 1920),
            "the driver's image",
        ),
        (driver, 1920, image_len - 1, below_luma, "too short for it"),
        (driver, 2048, 1 << 23, (2048 * 1080, 2048), "another pitch"),
        (None, 1920, image_len, below_luma, "no layout"),
    ] {
        assert_eq!(
            unreported_chroma(planes, 0, stride, 1080, len),
            want,
            "{why}"
        );
    }
    // The luma starts 4096 bytes in: the chroma keeps its distance from it.
    assert_eq!(
        unreported_chroma(driver, 4096, 1920, 1080, image_len + 4096),
        (2_097_152 + 4096, 1920)
    );
}

/// Env helper for ignored hardware tests. Run `--test-threads=1` — they mutate process env.
fn set_env(key: &str, val: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: `--test-threads=1` hardware tests only — no concurrent env access.
    unsafe { std::env::set_var(key, val) };
}

/// Same single-threaded contract as [`set_env`].
fn remove_env(key: &str) {
    // SAFETY: as `set_env` — single-threaded, no concurrent env access.
    unsafe { std::env::remove_var(key) };
}

/// Process env one test sets, removed when the guard drops, a failed step included, so a test
/// that panics leaves nothing set for the next one. Same contract as [`set_env`].
struct EnvGuard(Vec<&'static str>);

fn env_guard(vars: &[(&'static str, &str)]) -> EnvGuard {
    for (key, val) in vars {
        set_env(key, val);
    }
    EnvGuard(vars.iter().map(|(key, _)| *key).collect())
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for key in &self.0 {
            remove_env(key);
        }
    }
}

#[test]
fn ten_bit_rgb_maps_to_the_matching_nvenc_format_and_blend_mode() {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    // `x:R:G:B` = ARGB10; `x:B:G:R` = ABGR10. Blend mode must unpack this channel order; a
    // swap tints the pointer.
    assert_eq!(
        slot_fmt_of(F::NV_ENC_BUFFER_FORMAT_ARGB10),
        SlotFormat::X2Rgb10
    );
    assert_eq!(
        slot_fmt_of(F::NV_ENC_BUFFER_FORMAT_ABGR10),
        SlotFormat::X2Bgr10
    );
    assert_eq!(slot_fmt_of(F::NV_ENC_BUFFER_FORMAT_ARGB), SlotFormat::Argb);
}

/// Lane facts of a session at `depth`, HDR or SDR; the rest are the raw lane's defaults.
fn session_facts(depth: u8, hdr: bool) -> crate::nvenc_lane::Facts {
    crate::nvenc_lane::Facts {
        hdr_asked: hdr,
        depth_asked: depth,
        raw_wanted: true,
        direct_wanted: true,
        blend_wanted: false,
        stream_ordered_allowed: false,
    }
}

#[test]
fn a_ten_bit_session_keeps_packed_rgb_at_444() {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    // NVENC converts packed RGB to 4:4:4 itself and widens packed 8-bit to 10. A planar YUV444
    // slot is 8-bit and would cost a 10-bit session its depth.
    for (fmt, want) in [
        (PixelFormat::X2Rgb10, F::NV_ENC_BUFFER_FORMAT_ARGB10),
        (PixelFormat::X2Bgr10, F::NV_ENC_BUFFER_FORMAT_ABGR10),
    ] {
        assert_eq!(
            raw_copy_format(fmt, true, false, &session_facts(10, true), false),
            want
        );
        assert!(full_chroma_input(want), "{fmt:?} must keep 4:4:4");
    }
    let (argb, yuv444) = (F::NV_ENC_BUFFER_FORMAT_ARGB, F::NV_ENC_BUFFER_FORMAT_YUV444);
    let (nv12, p010) = (
        F::NV_ENC_BUFFER_FORMAT_NV12,
        F::NV_ENC_BUFFER_FORMAT_YUV420_10BIT,
    );
    // (format, 4:4:4, session depth, HDR, PUNKTFUNK_NV12) → slot
    for (fmt, chroma_444, depth, hdr, nv12_knob, want) in [
        (PixelFormat::Bgra, true, 10, false, true, argb),
        (PixelFormat::Bgrx, true, 10, false, false, argb),
        (PixelFormat::Bgra, true, 10, true, false, yuv444),
        (PixelFormat::Bgra, true, 8, false, true, yuv444),
        (PixelFormat::Nv12, true, 10, false, false, yuv444),
        (PixelFormat::Bgra, false, 10, false, true, argb),
        (PixelFormat::Bgra, false, 10, true, true, argb),
        (PixelFormat::Bgra, false, 8, false, true, nv12),
        (PixelFormat::Bgra, false, 8, false, false, argb),
        (PixelFormat::P010, false, 10, false, true, p010),
    ] {
        assert_eq!(
            raw_copy_format(
                fmt,
                chroma_444,
                false,
                &session_facts(depth, hdr),
                nv12_knob
            ),
            want,
            "{fmt:?} 444={chroma_444} depth={depth} hdr={hdr} nv12={nv12_knob}"
        );
    }
    assert!(full_chroma_input(argb));
}

/// A held packed 10-bit frame, `modifier` 0 for a LINEAR one, with a pointer that shows or not.
fn ten_bit_dmabuf(fmt: PixelFormat, modifier: u64, pointer: bool) -> CapturedFrame {
    CapturedFrame {
        provenance: Default::default(),
        width: 128,
        height: 128,
        pts_ns: 0,
        format: fmt,
        payload: FramePayload::Dmabuf(DmabufFrame {
            fd: std::fs::File::open("/dev/null").expect("a file").into(),
            fourcc: pf_frame::drm_fourcc(fmt).expect("a fourcc"),
            modifier,
            plane1: None,
            offset: 0,
            stride: 512,
            hold: None,
            health: pf_zerocopy::zero_copy_health(0x5010),
            rebuild: Default::default(),
        }),
        cursor: pointer.then(|| pf_frame::CursorOverlay {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            rgba: std::sync::Arc::new(vec![0xFF; 4]),
            serial: 1,
            hot_x: 0,
            hot_y: 0,
            visible: true,
        }),
    }
}

/// The worker's pass writes P010 for a packed 10-bit frame of a 4:2:0 session. A frame NVENC can
/// read in place, a 4:4:4 session and one that reframes keep the producer's packed layout, and a
/// pointer changes none of them.
#[test]
fn the_worker_converts_packed_ten_bit_rgb_to_p010() {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    const TILED: u64 = 0x0300_0000_0060_6010;
    let p010 = F::NV_ENC_BUFFER_FORMAT_YUV420_10BIT;
    for (fmt, packed) in [
        (PixelFormat::X2Rgb10, F::NV_ENC_BUFFER_FORMAT_ARGB10),
        (PixelFormat::X2Bgr10, F::NV_ENC_BUFFER_FORMAT_ABGR10),
    ] {
        // (modifier, in-place lane, 4:4:4, reframes) → slot
        for (modifier, in_place, chroma_444, reframes, want) in [
            (TILED, true, false, false, p010),
            (TILED, false, false, false, p010),
            (0, false, false, false, p010),
            (0, true, false, false, packed),
            (0, true, true, false, packed),
            (0, false, true, false, packed),
            (TILED, true, true, false, packed),
            (TILED, true, false, true, packed),
            (0, true, false, true, packed),
        ] {
            for (hdr, pointer) in [(true, false), (true, true), (false, false), (false, true)] {
                let mut enc = stub::closed(Facts {
                    direct_wanted: in_place,
                    ..session_facts(10, hdr)
                });
                enc.chroma_444_asked = chroma_444;
                enc.reframe = reframes.then(|| NvReframe {
                    crop: [0, 0, 128, 128],
                    out: (64, 64),
                    src: (128, 128),
                    staging: Vec::new(),
                });
                let frame = ten_bit_dmabuf(fmt, modifier, pointer);
                let FramePayload::Dmabuf(d) = &frame.payload else {
                    unreachable!()
                };
                let slot = enc.raw_buffer_format(&frame, d);
                assert_eq!(
                    slot, want,
                    "{fmt:?} modifier={modifier:#x} in_place={in_place} 444={chroma_444} \
                     reframes={reframes} hdr={hdr} pointer={pointer}"
                );
                // The stream's depth and colour are what the packed layout gives it.
                enc.take_input_format(&frame, slot);
                assert_eq!((enc.s.bit_depth, enc.s.hdr), (10, hdr));
                assert_eq!(enc.s.chroma_444, chroma_444);
            }
        }
    }
}

/// What `resolve_split_mode` actually reads (`query_caps` latch).
fn self_engines(enc: &NvencCudaEncoder) -> u32 {
    enc.s.encoder_engines
}

/// NV12 with real entropy. Driver-zeroed VRAM under CBR emits ~300 B/AU against an 833 KB
/// quota, so timings measure only pixel-proportional cost. `block=1` is incompressible
/// (RC overshoots); larger `block` is the only way to reach the low bits/frame end.
fn noise_nv12_frame(w: u32, h: u32, i: u32, block: usize) -> CapturedFrame {
    let buf = DeviceBuffer::alloc(PlaneLayout::Nv12, w, h).expect("alloc NV12 device buffer");
    let (uv_ptr, uv_pitch) = buf.uv().expect("NV12 buffer has a UV plane");
    let mut st = 0x2545_F491_4F6C_DD1Du64 ^ ((i as u64 + 1) << 32);
    let mut next = move || {
        st ^= st << 13;
        st ^= st >> 7;
        st ^= st << 17;
        st
    };
    let b = block.max(1);
    let mut plane = |pw: usize, ph: usize| -> Vec<u8> {
        let bw = pw.div_ceil(b);
        let cells: Vec<u8> = (0..(bw * ph.div_ceil(b)))
            .map(|_| (next() >> 24) as u8)
            .collect();
        let mut out = Vec::with_capacity(pw * ph);
        for y in 0..ph {
            let row = y / b * bw;
            for x in 0..pw {
                out.push(cells[row + x / b]);
            }
        }
        out
    };
    let y = plane(w as usize, h as usize);
    let uv = plane(w as usize, h as usize / 2);
    // SAFETY: `buf` is the live `w`×`h` NV12 allocation above, UV at `uv_pitch`; the caller
    // made the shared context current.
    unsafe {
        pf_zerocopy::cuda::write_plane_from_host(buf.ptr, buf.pitch, &y, w as usize, h as usize)
            .expect("upload Y plane");
        pf_zerocopy::cuda::write_plane_from_host(uv_ptr, uv_pitch, &uv, w as usize, h as usize / 2)
            .expect("upload UV plane");
    }
    CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns: i as u64 * 16_666_667,
        format: PixelFormat::Nv12,
        payload: FramePayload::Cuda(buf),
        cursor: None,
    }
}

fn nv12_frame(w: u32, h: u32, i: u32) -> CapturedFrame {
    // Uninit VRAM: session/RFI machinery, not picture fidelity.
    let buf = DeviceBuffer::alloc(PlaneLayout::Nv12, w, h).expect("alloc NV12 device buffer");
    CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns: i as u64 * 16_666_667,
        format: PixelFormat::Nv12,
        payload: FramePayload::Cuda(buf),
        cursor: None,
    }
}

/// Hardware: GUID probe. Every NVENC encodes H.264 — `h264 = false` means enumeration is
/// broken.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on an NVIDIA box"]
fn nvenc_codec_probe_reports_real_gpu_support() {
    let probed = probe_support();
    let caps = probed.codecs;
    eprintln!(
        "NVENC probe: h264={} h265={} av1={} hevc_444={}",
        caps.h264, caps.h265, caps.av1, probed.hevc_444
    );
    assert!(
        caps.h264,
        "every NVENC generation encodes H.264 — a false here means the GUID enumeration \
         failed, which would narrow the host's codec advertisement"
    );
    assert!(
        !probed.hevc_444 || caps.h265,
        "a 4:4:4-capable HEVC that is not in the GUID list is contradictory"
    );
    let again = probe_support();
    assert_eq!(
        (caps.h264, caps.h265, caps.av1, probed.hevc_444),
        (
            again.codecs.h264,
            again.codecs.h265,
            again.codecs.av1,
            again.hevc_444
        ),
        "the probe must be stable — it is cached once and drives every later negotiation"
    );
}

#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_smoke_rfi_anchor() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");

    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    // Warm-up: 8 frames, wire indices 0..7.
    let mut aus = 0usize;
    let mut first_key = false;
    for i in 0..8u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            if aus == 0 {
                first_key = au.keyframe;
            }
            aus += 1;
        }
    }
    assert!(aus > 0, "no AUs produced");
    assert!(
        first_key,
        "first AU must be a keyframe (session opening IDR)"
    );
    assert!(enc.caps().supports_rfi, "RTX NVENC must advertise RFI");

    // In-DPB range (RFI_DPB=5 ⇒ 3..=7 live). Must be real RFI, not an IDR fallback.
    assert!(
        enc.invalidate_ref_frames(5, 6),
        "invalidate_ref_frames should succeed for an in-DPB range"
    );

    // Re-anchor AU: `recovery_anchor`, not a forced IDR.
    let frame = nv12_frame(W, H, 8);
    enc.submit_indexed(&frame, 8).expect("submit post-RFI");
    let mut saw_anchor = false;
    let mut anchor_was_keyframe = false;
    while let Some(au) = enc.poll().expect("poll") {
        if au.recovery_anchor {
            saw_anchor = true;
            anchor_was_keyframe = au.keyframe;
        }
    }
    assert!(
        saw_anchor,
        "the post-RFI AU must carry recovery_anchor (the F2 fix)"
    );
    assert!(
        !anchor_was_keyframe,
        "RFI re-anchor must be a P-frame, not an IDR"
    );
    enc.flush().ok();
    println!("nvenc_cuda smoke: {aus} AUs, RFI succeeded, recovery-anchor tagged on the P-frame");
}

/// The wave soak ([`crate::smoke_pattern::WaveSoak`], its `PF_WAVE_*` knobs) on the CUDA
/// session, frames uploaded from host memory; 10-bit feeds XBGR2101010, the Windows soak's
/// R10G10B10A2 bytes.
///
/// `cargo test -p pf-encode --features nvenc --release nvenc_cuda_wave_soak -- --ignored --nocapture`
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on an NVIDIA Linux box"]
fn nvenc_cuda_wave_soak() {
    let soak = crate::smoke_pattern::WaveSoak::from_env();
    let (w, h, fps, ten_bit) = (soak.w, soak.h, soak.fps, soak.ten_bit);
    let format = if ten_bit {
        PixelFormat::X2Bgr10
    } else {
        PixelFormat::Bgra
    };
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        soak.codec,
        format,
        w,
        h,
        fps,
        soak.mbps * 1_000_000,
        true,
        if ten_bit { 10 } else { 8 },
        format.is_ten_bit(),
        ChromaFormat::Yuv420,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    soak.run(
        "nvenc-cuda",
        &mut enc,
        |e| &e.s,
        |i| {
            let (w, h) = (w as usize, h as usize);
            let px = if ten_bit {
                crate::smoke_pattern::scroll_pattern_rgb10(w, h, i)
            } else {
                crate::smoke_pattern::scroll_pattern(w, h, i)
            };
            CapturedFrame {
                provenance: Default::default(),
                width: w as u32,
                height: h as u32,
                pts_ns: i as u64 * 1_000_000_000 / u64::from(fps),
                format,
                payload: FramePayload::Cpu(px),
                cursor: None,
            }
        },
    );
}

/// The anchor soak ([`crate::smoke_pattern::Soak`], its `PF_WAVE_*` knobs) on the CUDA
/// session. With `PF_WAVE_CONFIRM` and a `PF_WAVE_LAG` past the short-term window, every ask
/// anchors on a kept long-term picture instead of starting a wave.
///
/// `cargo test -p pf-encode --features nvenc --release nvenc_cuda_anchor_soak -- --ignored --nocapture`
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on an NVIDIA Linux box"]
fn nvenc_cuda_anchor_soak() {
    let soak = crate::smoke_pattern::Soak::from_env();
    let (w, h, fps) = (soak.w, soak.h, soak.fps);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        soak.codec,
        PixelFormat::Bgra,
        w,
        h,
        fps,
        soak.mbps * 1_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    soak.run("nvenc-cuda", &mut enc, |i| CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns: i as u64 * 1_000_000_000 / u64::from(fps),
        format: PixelFormat::Bgra,
        payload: FramePayload::Cpu(crate::smoke_pattern::scroll_pattern(
            w as usize, h as usize, i,
        )),
        cursor: None,
    });
}

/// Packed `X2Rgb10` (NVENC `ARGB10`, no host CSC). Uninit VRAM: session machinery, not
/// picture fidelity.
fn rgb10_frame(w: u32, h: u32, i: u32) -> CapturedFrame {
    let buf =
        DeviceBuffer::alloc(PlaneLayout::Packed32, w, h).expect("alloc packed RGB device buffer");
    CapturedFrame {
        provenance: Default::default(),
        width: w,
        height: h,
        pts_ns: i as u64 * 16_666_667,
        format: PixelFormat::X2Rgb10,
        payload: FramePayload::Cuda(buf),
        cursor: None,
    }
}

/// Hardware: packed 10-bit → `ARGB10`. Depth follows the input and the session's HDR
/// verdict rides on it — that pair selects Main10 / BT.2020 PQ. HEVC keeps it at 4:4:4.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit encode"]
fn nvenc_cuda_hdr10_packed_rgb() {
    for (codec, chroma) in [
        (Codec::H265, ChromaFormat::Yuv420),
        (Codec::Av1, ChromaFormat::Yuv420),
        (Codec::H265, ChromaFormat::Yuv444),
    ] {
        const W: u32 = 1280;
        const H: u32 = 720;
        pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
        let mut enc = NvencCudaEncoder::open(
            codec,
            PixelFormat::X2Rgb10,
            W,
            H,
            60,
            20_000_000,
            true,
            10,
            true,
            chroma,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");

        let mut aus = 0usize;
        let mut first_key = false;
        let mut stream: Vec<u8> = Vec::new();
        for i in 0..4u32 {
            enc.submit_indexed(&rgb10_frame(W, H, i), i)
                .expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                if aus == 0 {
                    first_key = au.keyframe;
                }
                assert!(!au.data.is_empty(), "empty AU");
                stream.extend_from_slice(&au.data);
                aus += 1;
            }
        }
        enc.flush().ok();
        // Dump for out-of-band ffprobe. In-tree we only see the encoder's own config.
        if let Ok(home) = std::env::var("HOME") {
            let ext = if codec == Codec::Av1 { "obu" } else { "h265" };
            let tag = if chroma.is_444() { "-444" } else { "" };
            let path = format!("{home}/nvenc-hdr10{tag}.{ext}");
            if std::fs::write(&path, &stream).is_ok() {
                println!(
                    "nvenc_cuda HDR10 {codec:?}: wrote {path} ({} bytes)",
                    stream.len()
                );
            }
        }
        assert!(aus > 0, "{codec:?}: no AUs produced");
        assert!(first_key, "{codec:?}: first AU must be the session IDR");
        // Depth + HDR came from the input format.
        assert_eq!(enc.s.bit_depth, 10, "{codec:?}: must have derived 10-bit");
        assert!(
            enc.s.hdr,
            "{codec:?}: must have derived HDR from the PQ format"
        );
        assert_eq!(
            enc.s.buffer_fmt,
            nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_ARGB10,
            "{codec:?}: X2Rgb10 must ingest as ARGB10"
        );
        assert_eq!(
            enc.caps().chroma_444,
            chroma.is_444(),
            "{codec:?}: packed 10-bit must keep the chroma asked for"
        );
        println!("nvenc_cuda HDR10 {codec:?}: {aus} AUs, ARGB10 in, 10-bit derived");
    }
}

#[test]
fn a_shrunk_cursor_keeps_its_colour_at_a_soft_edge() {
    // 4x2: an opaque red half and a transparent half, halved to 2x1.
    let mut px = Vec::new();
    for x in 0..4 {
        px.extend(if x < 2 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 0, 0]
        });
    }
    let row: Vec<u8> = px.iter().chain(px.iter()).copied().collect();
    let out = shrink_rgba(&row, 4, 2, 2, 1);
    assert_eq!(out, vec![255, 0, 0, 255, 0, 0, 0, 0]);
    // A half-covered block keeps full red at half alpha, not a darkened red.
    let out = shrink_rgba(&row, 4, 2, 1, 1);
    assert_eq!(out, vec![255, 0, 0, 127]);
}

/// A reframed PQ pointer shrinks as sRGB: white beside black gives sRGB mid grey, not the far
/// darker mean of their PQ codes.
#[test]
fn a_shrunk_pq_cursor_averages_srgb() {
    let ov = pf_frame::CursorOverlay {
        x: 0,
        y: 0,
        w: 2,
        h: 1,
        rgba: std::sync::Arc::new(vec![255, 255, 255, 255, 0, 0, 0, 255]),
        serial: 1,
        hot_x: 0,
        hot_y: 0,
        visible: true,
    };
    let grey = pf_frame::hdr::srgb_rgba_to_pq(&[127, 127, 127, 255]);
    assert_eq!(*blend_bitmap(&ov, Some((1, 1)), true), grey);
    assert_eq!(
        *blend_bitmap(&ov, Some((1, 1)), false),
        [127, 127, 127, 255]
    );
    assert_eq!(blend_bitmap(&ov, None, false), ov.rgba);
}

/// Hardware: a reframed session encodes the crop at half size. The decoded picture's edges
/// hold the crop's own colours, none of the frame around it.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg — run on the RTX box (.21)"]
fn nvenc_cuda_reframe_crops_and_scales() {
    const SW: u32 = 768;
    const SH: u32 = 432;
    const W: u32 = 256;
    const H: u32 = 144;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Bgrx,
        W,
        H,
        60,
        8_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    assert!(enc.caps().crops_input && enc.caps().downscales_input);
    enc.set_input_crop([128, 72, 512, 288]).expect("reframe");
    // BGRX: green rows outside the crop, blue columns beside it, red then white inside.
    let mut px = vec![0u8; (SW * SH * 4) as usize];
    for y in 0..SH {
        for x in 0..SW {
            let c: [u8; 4] = if !(72..360).contains(&y) {
                [40, 200, 40, 255]
            } else if !(128..640).contains(&x) {
                [200, 40, 40, 255]
            } else if x < 384 {
                [40, 40, 200, 255]
            } else {
                [235, 235, 235, 255]
            };
            let i = ((y * SW + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    let mut stream = Vec::new();
    for i in 0..4u32 {
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: SW,
            height: SH,
            pts_ns: u64::from(i) * 16_666_667,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu(px.clone()),
            cursor: None,
        };
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        stream.extend_from_slice(&au.data);
    }
    assert_eq!(
        (enc.s.width, enc.s.height),
        (W, H),
        "the session runs at the reframed size"
    );
    let Some(rgb) = decode_first_rgb(&stream, "nvenc-reframe.h265", W, H) else {
        println!("no ffmpeg — skipping the picture check");
        return;
    };
    let at = |x: u32, y: u32| {
        let i = ((y * W + x) * 3) as usize;
        [rgb[i], rgb[i + 1], rgb[i + 2]]
    };
    let near = |got: [u8; 3], want: [u8; 3], what: &str| {
        assert!(
            got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 40),
            "{what}: got {got:?}, want {want:?}"
        );
    };
    near(at(3, H / 2), [200, 40, 40], "left edge is the crop's red");
    near(
        at(W - 4, H / 2),
        [235, 235, 235],
        "right edge is the crop's white",
    );
    near(at(W / 4, 2), [200, 40, 40], "top edge has no green");
    near(
        at(W * 3 / 4, H - 3),
        [235, 235, 235],
        "bottom edge has no green",
    );
}

/// The first picture of an HEVC `stream` as `w`x`h` RGB24, through ffmpeg. `None` without ffmpeg.
fn decode_first_rgb(stream: &[u8], name: &str, w: u32, h: u32) -> Option<Vec<u8>> {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, stream).expect("write the stream");
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .ok()?;
    assert_eq!(
        out.stdout.len(),
        (w * h * 3) as usize,
        "decoded size: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(out.stdout)
}

/// Hardware probe: what NVENC's own RGB conversion writes at the VUI's range (SDR at full and
/// studio, HDR at full), for 8-bit BGRA (BT.709) and packed 10-bit RGB (HDR10 BT.2020, or 10-bit
/// SDR BT.709), at 4:2:0 and 4:4:4. Solid white, mid grey and red go in packed (NVENC's CSC, no host pass) and the
/// decoded codes come out untouched: white Y' 255 / 1023 means full range, 235 / 940 studio;
/// red Y' 54 means BT.709, 76 BT.601, 269 BT.2020. Prints, never asserts: the answer decides
/// which input paths skip the host's converter.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit HEVC 4:4:4, and ffmpeg — the RTX box (.21)"]
fn nvenc_rgb_input_range_probe() {
    const W: u32 = 256;
    const H: u32 = 144;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    // x:R:G:B 2:10:10:10 LE: B in the low bits.
    let rgb10 = |r: u32, g: u32, b: u32| (b | g << 10 | r << 20).to_le_bytes();
    let (c420, c444) = (ChromaFormat::Yuv420, ChromaFormat::Yuv444);
    for (name, fmt, depth, hdr, chroma, px) in [
        (
            "white",
            PixelFormat::Bgra,
            8,
            false,
            c420,
            [255u8, 255, 255, 255],
        ),
        (
            "grey128",
            PixelFormat::Bgra,
            8,
            false,
            c420,
            [128, 128, 128, 255],
        ),
        ("red", PixelFormat::Bgra, 8, false, c420, [0, 0, 255, 255]),
        (
            "white",
            PixelFormat::X2Rgb10,
            10,
            true,
            c420,
            rgb10(1023, 1023, 1023),
        ),
        (
            "grey512",
            PixelFormat::X2Rgb10,
            10,
            true,
            c420,
            rgb10(512, 512, 512),
        ),
        (
            "red",
            PixelFormat::X2Rgb10,
            10,
            true,
            c420,
            rgb10(1023, 0, 0),
        ),
        (
            "white",
            PixelFormat::Bgra,
            8,
            false,
            c444,
            [255, 255, 255, 255],
        ),
        ("red", PixelFormat::Bgra, 8, false, c444, [0, 0, 255, 255]),
        (
            "white",
            PixelFormat::X2Rgb10,
            10,
            false,
            c444,
            rgb10(1023, 1023, 1023),
        ),
        (
            "red",
            PixelFormat::X2Rgb10,
            10,
            false,
            c444,
            rgb10(1023, 0, 0),
        ),
    ] {
        for asked_full in [true, false].into_iter().filter(|&f| f || !hdr) {
            let mut enc = NvencCudaEncoder::open(
                Codec::H265,
                fmt,
                W,
                H,
                60,
                8_000_000,
                false,
                depth,
                hdr,
                chroma,
                false,
                1,
                asked_full,
                &Knobs::from_env(),
            )
            .expect("open NVENC CUDA session");
            let mut stream = Vec::new();
            for i in 0..4u32 {
                let buf = DeviceBuffer::alloc(PlaneLayout::Packed32, W, H)
                    .expect("alloc packed RGB device buffer");
                let pixels = px.repeat((W * H) as usize);
                // SAFETY: `buf` is a live packed allocation of `W`×`H` 4-byte pixels at `pitch`;
                // the context is current (above).
                unsafe {
                    pf_zerocopy::cuda::write_plane_from_host(
                        buf.ptr,
                        buf.pitch,
                        &pixels,
                        (W * 4) as usize,
                        H as usize,
                    )
                }
                .expect("upload the fill");
                let frame = CapturedFrame {
                    provenance: Default::default(),
                    width: W,
                    height: H,
                    pts_ns: u64::from(i) * 16_666_667,
                    format: fmt,
                    payload: FramePayload::Cuda(buf),
                    cursor: None,
                };
                enc.submit_indexed(&frame, i).expect("submit");
                while let Some(au) = enc.poll().expect("poll") {
                    stream.extend_from_slice(&au.data);
                }
            }
            enc.flush().expect("flush");
            while let Some(au) = enc.poll().expect("poll") {
                stream.extend_from_slice(&au.data);
            }
            let (full_range, buffer_fmt) = (enc.s.full_range, enc.s.buffer_fmt);
            let is444 = chroma.is_444();
            let file = format!(
                "nvenc-range-{name}-{depth}-{}-{}.h265",
                if is444 { 444 } else { 420 },
                if asked_full { "full" } else { "studio" }
            );
            let Some(yuv) = decode_first_yuv(&stream, &file, W, H, depth == 10, is444) else {
                println!("no ffmpeg — skipping the probe");
                return;
            };
            let n = (W * H) as usize;
            let plane = if is444 { n } else { n / 4 };
            println!(
                "nvenc packed-RGB {name} {depth}-bit {}{}: Y' {} Cb {} Cr {} (VUI full_range={}, \
             input {buffer_fmt:?})",
                if is444 { "4:4:4" } else { "4:2:0" },
                if hdr { " HDR10" } else { "" },
                yuv[n / 2],
                yuv[n + plane / 2],
                yuv[n + plane + plane / 2],
                u8::from(full_range)
            );
        }
    }
}

/// The first picture of an HEVC `stream` as `w`x`h` planar codes (`ten_bit`: 16-bit LE
/// samples; `full_chroma`: 4:4:4), through ffmpeg and untouched by any range conversion.
/// `None` without ffmpeg.
fn decode_first_yuv(
    stream: &[u8],
    name: &str,
    w: u32,
    h: u32,
    ten_bit: bool,
    full_chroma: bool,
) -> Option<Vec<u16>> {
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, stream).expect("write the stream");
    let pix_fmt = match (ten_bit, full_chroma) {
        (false, false) => "yuv420p",
        (true, false) => "yuv420p10le",
        (false, true) => "yuv444p",
        (true, true) => "yuv444p10le",
    };
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", pix_fmt, "-"])
        .output()
        .ok()?;
    let samples = (if full_chroma {
        w * h * 3
    } else {
        w * h * 3 / 2
    }) as usize;
    let bytes = out.stdout;
    assert_eq!(
        bytes.len(),
        samples * if ten_bit { 2 } else { 1 },
        "decoded size: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(if ten_bit {
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    } else {
        bytes.iter().map(|&b| u16::from(b)).collect()
    })
}

/// Hardware: an uploaded CPU frame takes the cursor blend, as a CUDA buffer does. The decoded
/// picture holds the white pointer on the grey frame, and `caps()` reports the blend.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg — run on the RTX box (.21)"]
fn nvenc_cuda_cpu_frame_blends_the_cursor() {
    const W: u32 = 256;
    const H: u32 = 144;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Bgrx,
        W,
        H,
        60,
        8_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        true,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let cursor = pf_frame::CursorOverlay {
        x: 64,
        y: 40,
        w: 32,
        h: 32,
        rgba: std::sync::Arc::new(vec![0xFF; 32 * 32 * 4]),
        serial: 1,
        hot_x: 0,
        hot_y: 0,
        visible: true,
    };
    let mut stream = Vec::new();
    for i in 0..4u32 {
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: W,
            height: H,
            pts_ns: u64::from(i) * 16_666_667,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Cpu([40u8, 40, 40, 255].repeat((W * H) as usize)),
            cursor: Some(cursor.clone()),
        };
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    enc.flush().expect("flush");
    while let Some(au) = enc.poll().expect("poll") {
        stream.extend_from_slice(&au.data);
    }
    assert!(
        enc.caps().blends_cursor,
        "the slot device came up, so the session blends"
    );
    let Some(rgb) = decode_first_rgb(&stream, "nvenc-cpu-cursor.h265", W, H) else {
        println!("no ffmpeg — skipping the picture check");
        return;
    };
    let red = |x: u32, y: u32| rgb[((y * W + x) * 3) as usize];
    assert!(
        red(80, 56) > 200,
        "the pointer is in the picture: {}",
        red(80, 56)
    );
    assert!(
        red(200, 120) < 80,
        "the frame around it is untouched: {}",
        red(200, 120)
    );
    println!(
        "nvenc_cuda CPU-frame cursor blend: pointer {}, frame {}",
        red(80, 56),
        red(200, 120)
    );
}

/// Hardware: a CPU NV12 frame of odd size uploads whole, its last chroma row and column too.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run on the RTX box (.21)"]
fn nvenc_cuda_cpu_nv12_uploads_every_chroma_row() {
    const W: u32 = 129;
    const H: u32 = 65;
    let mut enc = stub::closed(session_facts(8, false));
    let bytes: Vec<u8> = (0..W * H + 130 * 33).map(|i| (i % 251) as u8).collect();
    let frame = CapturedFrame {
        provenance: Default::default(),
        width: W,
        height: H,
        pts_ns: 0,
        format: PixelFormat::Nv12,
        payload: FramePayload::Cpu(Vec::new()),
        cursor: None,
    };
    let buf = enc.upload_cpu(&frame, &bytes).expect("upload");
    let mut got = Vec::new();
    for ((ptr, pitch), (row, rows)) in buf.plane_spans() {
        got.extend(cuda::read_plane_to_host(ptr, pitch, row, rows).expect("read back"));
    }
    assert!(got == bytes, "a plane came back different");
}

/// Hardware: cursor blend on a 10-bit packed slot. An 8-bit fallback would tint the
/// pointer. Blend correctness is display-referred — not asserted here.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit encode"]
fn nvenc_cuda_hdr10_cursor_blend() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if !Knobs::from_env().nvenc_stream_ordered || async_retrieve_requested() {
        println!("skipped: stream-ordered submit disabled by env");
        return;
    }
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::X2Rgb10,
        W,
        H,
        60,
        8_000_000,
        true,
        10,
        true,
        ChromaFormat::Yuv420,
        true, // Vulkan slot ring + 10-bit blend
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let cursor = |serial: u64, x: i32, y: i32| pf_frame::CursorOverlay {
        x,
        y,
        w: 32,
        h: 32,
        rgba: std::sync::Arc::new(vec![0xFF; 32 * 32 * 4]),
        serial,
        hot_x: 0,
        hot_y: 0,
        visible: true,
    };
    let mut aus = 0usize;
    for i in 0..6u32 {
        let mut frame = rgb10_frame(W, H, i);
        // Serial flip at frame 3 (upload quiesce); position moves every frame.
        frame.cursor = Some(cursor(
            if i < 3 { 1 } else { 2 },
            40 + i as i32 * 9,
            60 + i as i32 * 5,
        ));
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            assert!(!au.data.is_empty(), "empty AU");
            aus += 1;
        }
    }
    enc.flush().ok();
    assert!(aus > 0, "no AUs produced");
    assert_eq!(enc.s.bit_depth, 10, "must be a 10-bit session");
    assert_eq!(
        slot_fmt_of(enc.s.buffer_fmt),
        SlotFormat::X2Rgb10,
        "the blend must target the 10-bit packed slot layout, not the 8-bit one"
    );
    assert!(
        enc.caps().blends_cursor,
        "the direct-SDK path must still report a cursor blend at 10-bit"
    );
    println!("nvenc_cuda HDR10 cursor blend: {aus} AUs, slot fmt X2Rgb10");
}

/// Hardware: a packed-RGB 8-bit capture under a 10-bit session encodes a 10-bit stream,
/// BT.709, no PQ (the `.obu`/`.h265` land in `PUNKTFUNK_SMOKE_DIR` for `ffprobe`: each must
/// read `yuv420p10le` bt709). The planar arms are the regression guard: real Linux capture
/// is NV12 (and 4:4:4 is planar YUV444), which NVENC refuses in a 10-bit session — the
/// encoder must degrade those to 8-bit rather than fail `register_resource`.
///
/// `cargo test -p pf-encode --features nvenc --lib nvenc_cuda_sdr10 -- --ignored --nocapture`
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_sdr10_from_eight_bit_capture() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let dir = std::env::var("PUNKTFUNK_SMOKE_DIR").unwrap_or_else(|_| ".".into());
    let cpu_frame = |i: u32| CapturedFrame {
        provenance: Default::default(),
        width: W,
        height: H,
        pts_ns: u64::from(i) * 16_666_667,
        format: PixelFormat::Bgra,
        payload: FramePayload::Cpu(crate::smoke_pattern::scroll_pattern(
            W as usize, H as usize, i as usize,
        )),
        cursor: None,
    };
    for (codec, tag, ext) in [(Codec::Av1, "av1", "obu"), (Codec::H265, "hevc", "h265")] {
        pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
        let mut enc = NvencCudaEncoder::open(
            codec,
            PixelFormat::Bgra,
            W,
            H,
            60,
            40_000_000,
            true,
            10,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA SDR-10 session");
        let mut stream = Vec::new();
        for i in 0..12u32 {
            enc.submit_indexed(&cpu_frame(i), i).expect("submit SDR-10");
            while let Some(au) = enc.poll().expect("poll") {
                stream.extend_from_slice(&au.data);
            }
        }
        enc.flush().ok();
        assert!(!stream.is_empty(), "{tag}: no AUs produced");
        assert_eq!(
            enc.s.bit_depth, 10,
            "{tag}: an 8-bit capture must still encode 10-bit"
        );
        assert!(
            !enc.s.hdr,
            "{tag}: 10-bit SDR must not claim HDR — that stamps a PQ VUI"
        );
        let path = format!("{dir}/nvenc-cuda-sdr10-{tag}.{ext}");
        std::fs::write(&path, &stream).expect("write");
        println!(
            "nvenc_cuda SDR-10 {tag}: {} bytes, depth={} hdr={} -> {path}",
            stream.len(),
            enc.s.bit_depth,
            enc.s.hdr
        );
    }

    // Regression guard: a planar 8-bit capture (real Linux default is NV12; 4:4:4 is
    // planar YUV444) under a 10-bit-negotiated session must degrade to 8-bit and encode,
    // never fail register_resource and end the video.
    for (label, fmt, chroma, layout) in [
        (
            "nv12",
            PixelFormat::Nv12,
            ChromaFormat::Yuv420,
            PlaneLayout::Nv12,
        ),
        (
            "yuv444",
            PixelFormat::Yuv444,
            ChromaFormat::Yuv444,
            PlaneLayout::Yuv444,
        ),
    ] {
        pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            fmt,
            W,
            H,
            60,
            40_000_000,
            true,
            10,
            fmt.is_ten_bit(),
            chroma,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open planar SDR-10 session");
        let mut aus = 0usize;
        for i in 0..4u32 {
            let frame = CapturedFrame {
                provenance: Default::default(),
                width: W,
                height: H,
                pts_ns: u64::from(i) * 16_666_667,
                format: fmt,
                payload: FramePayload::Cuda(
                    DeviceBuffer::alloc(layout, W, H).expect("alloc planar device buffer"),
                ),
                cursor: None,
            };
            enc.submit_indexed(&frame, i)
                .unwrap_or_else(|e| panic!("{label}: planar submit must degrade, not fail: {e:#}"));
            while let Some(_au) = enc.poll().expect("poll") {
                aus += 1;
            }
        }
        enc.flush().ok();
        assert_eq!(
            enc.s.bit_depth, 8,
            "{label}: a planar 8-bit capture must degrade to 8-bit"
        );
        assert!(!enc.s.hdr, "{label}: SDR");
        assert!(aus > 0, "{label}: no AUs");
        println!("nvenc_cuda SDR-10 {label}: degraded to 8-bit, {aus} AUs (no crash)");
    }
}

/// Hardware: HEVC FREXT YUV444 (stacked-plane copy NV12 does not exercise).
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_yuv444() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Yuv444,
        W,
        H,
        60,
        40_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv444,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA 4:4:4 session");

    let mut aus = 0usize;
    for i in 0..6u32 {
        let buf =
            DeviceBuffer::alloc(PlaneLayout::Yuv444, W, H).expect("alloc YUV444 device buffer");
        let frame = CapturedFrame {
            provenance: Default::default(),
            width: W,
            height: H,
            pts_ns: i as u64 * 16_666_667,
            format: PixelFormat::Yuv444,
            payload: FramePayload::Cuda(buf),
            cursor: None,
        };
        enc.submit_indexed(&frame, i).expect("submit 444");
        while let Some(_au) = enc.poll().expect("poll") {
            aus += 1;
        }
    }
    assert!(aus > 0, "no 4:4:4 AUs produced");
    assert!(enc.caps().chroma_444, "RTX NVENC HEVC must report 4:4:4");
    println!("nvenc_cuda 4:4:4 smoke: {aus} AUs, caps.chroma_444=true");
}

/// Hardware: an in-place rate retarget up and down emits no IDR
/// ([`crate::smoke_pattern::reconfigure_no_idr`]).
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_reconfigure_no_idr() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    crate::smoke_pattern::reconfigure_no_idr(
        &mut enc,
        |i| nv12_frame(W, H, i as u32),
        &[60_000_000, 10_000_000],
    );
}

/// Hardware: can `splitEncodeMode` move in place (`resetEncoder=0`) without an IDR?
/// Sub-frame off — HEVC forced-split + sub-frame is unsupported, which would reject for
/// the wrong reason. Reports the verdict; asserts only that the measurement is valid.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_split_reconfigure_in_place() {
    use nv::NV_ENC_SPLIT_ENCODE_MODE as M;
    const W: u32 = 1920;
    const H: u32 = 1080;
    const BPS: u64 = 40_000_000;
    let disable = M::NV_ENC_SPLIT_DISABLE_MODE as u32;
    let two = M::NV_ENC_SPLIT_TWO_FORCED_MODE as u32;

    // Sub-frame off; open split-disabled so the switch is a real change.
    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    set_env("PUNKTFUNK_SPLIT_ENCODE", "0");

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        BPS,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let submit_and_poll = |enc: &mut NvencCudaEncoder, range: std::ops::Range<u32>| {
        let (mut aus, mut keyframes) = (0usize, 0usize);
        for i in range {
            let frame = nv12_frame(W, H, i);
            enc.submit_indexed(&frame, i).expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                aus += 1;
                keyframes += au.keyframe as usize;
            }
        }
        (aus, keyframes)
    };

    // Session is lazy; reconfigure while `!inited` short-circuits to `true`.
    let (aus, kfs) = submit_and_poll(&mut enc, 0..4);
    assert!(aus > 0, "no AUs before the reconfigure");
    assert_eq!(kfs, 1, "exactly the opening IDR before the reconfigure");
    assert!(
        enc.s.inited(),
        "session must be live for the spike to mean anything"
    );
    assert_eq!(
        enc.s.split_mode, disable,
        "the spike needs to OPEN split-disabled so the switch is a real change"
    );

    // Forced-2 on a 1-engine GPU is rejected for the wrong reason.
    // SAFETY: live session (`inited`); `get_cap` returns 0 on driver error.
    let engines = unsafe {
        enc.s.get_cap(
            enc.s.handle(),
            nv::NV_ENC_CAPS::NV_ENC_CAPS_NUM_ENCODER_ENGINES,
        )
    };
    println!(
        "S1: NV_ENC_CAPS_NUM_ENCODER_ENGINES = {engines} (query_caps latched \
         encoder_engines={})",
        self_engines(&enc)
    );
    // `resolve_split_mode` reads the latched field, not the live cap.
    assert_eq!(
        self_engines(&enc),
        engines.max(0) as u32,
        "query_caps must latch NUM_ENCODER_ENGINES — resolve_split_mode reads that field, \
         not the live cap"
    );
    assert!(
        engines >= 2,
        "this GPU reports {engines} NVENC engine(s) — S1 is not interpretable here, run it on \
         a 2-engine card"
    );

    // Change only `splitEncodeMode`.
    enc.s.split_mode = two;
    let accepted = enc.reconfigure_bitrate(BPS);
    println!("S1: reconfigure DISABLE→TWO_FORCED accepted = {accepted}");

    let verdict = if !accepted {
        // Live session is still split-disabled — keep the field truthful.
        enc.s.split_mode = disable;
        "FAIL — driver REJECTED the in-place splitEncodeMode change"
    } else {
        let (aus, kfs) = submit_and_poll(&mut enc, 4..8);
        assert!(aus > 0, "no AUs after the accepted reconfigure");
        if kfs == 0 {
            "PASS — accepted with NO IDR: mid-stream split adaptation is free"
        } else {
            "FAIL — accepted but forced an IDR (silently), which is the same as a rejection"
        }
    };
    println!("S1 VERDICT: {verdict}");

    // Reverse only if the forward change was accepted.
    if accepted {
        enc.s.split_mode = disable;
        let back = enc.reconfigure_bitrate(BPS);
        let kfs = if back {
            submit_and_poll(&mut enc, 8..12).1
        } else {
            usize::MAX
        };
        println!("S1: reverse TWO_FORCED→DISABLE accepted = {back}, keyframes after = {kfs}");
    }

    enc.flush().ok();
    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
}

/// Hardware: did an accepted in-place split actually take effect? A = fresh DISABLE, B =
/// fresh TWO_FORCED, C = DISABLE→TWO in place. C ≈ B ⇒ real; C ≈ A ⇒ ignored.
/// Bytes/AU are load-bearing: uninit VRAM under CBR can collapse every leg.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_split_reconfigure_takes_effect() {
    use nv::NV_ENC_SPLIT_ENCODE_MODE as M;
    use std::time::Instant;
    const W: u32 = 3840;
    const H: u32 = 2160;
    const BPS: u64 = 400_000_000;
    const WARMUP: u32 = 8;
    const MEASURED: u32 = 24;
    /// Post-switch discard. Split does not reach steady state on frame 0; 16 was enough
    /// for the switched leg to match a fresh TWO_FORCED session.
    const SETTLE: u32 = 16;
    let two = M::NV_ENC_SPLIT_TWO_FORCED_MODE as u32;

    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");

    // Rotated buffers do not help: the driver still returns zeroed VRAM. This harness
    // measures pixel-proportional cost only.
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let frames: Vec<CapturedFrame> = (0..4).map(|i| nv12_frame(W, H, i)).collect();

    // (early p50 µs, late p50 µs, median B/AU).
    let run_leg = |open_split: &str, switch_to: Option<u32>| -> (u128, u128, usize) {
        set_env("PUNKTFUNK_SPLIT_ENCODE", open_split);
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            W,
            H,
            60,
            BPS,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");

        // Same measured length; a switched leg starts `SETTLE` frames later.
        let measure_from = if switch_to.is_some() {
            WARMUP + SETTLE
        } else {
            WARMUP
        };
        let (mut times, mut sizes) = (Vec::new(), Vec::new());
        for i in 0..(measure_from + MEASURED) {
            // In-place switch once, after warmup.
            if i == WARMUP {
                if let Some(target) = switch_to {
                    enc.s.split_mode = target;
                    assert!(
                        enc.reconfigure_bitrate(BPS),
                        "in-place split switch must be accepted (S1a proved it is)"
                    );
                    continue;
                }
            }
            let t0 = Instant::now();
            enc.submit_indexed(&frames[(i % 4) as usize], i)
                .expect("submit");
            let mut got = 0usize;
            while let Some(au) = enc.poll().expect("poll") {
                got = au.data.len();
            }
            let dt = t0.elapsed().as_micros();
            if i >= measure_from {
                times.push(dt);
                sizes.push(got);
            }
        }
        enc.flush().ok();
        // Early vs late: a whole-window median of a settling switch lands between the arms.
        let half = times.len() / 2;
        let med = |s: &[u128]| {
            let mut v = s.to_vec();
            v.sort_unstable();
            v[v.len() / 2]
        };
        let (early, late) = (med(&times[..half]), med(&times[half..]));
        sizes.sort_unstable();
        (early, late, sizes[sizes.len() / 2])
    };

    let (a_early, a_late, a_bytes) = run_leg("0", None);
    let (b_early, b_late, b_bytes) = run_leg("2", None);
    let (c_early, c_late, c_bytes) = run_leg("0", Some(two));
    let (a_us, b_us, c_us) = (a_late, b_late, c_late);

    println!("S1b @ {W}x{H}@60 HEVC 8-bit, {} Mbps CBR:", BPS / 1_000_000);
    println!("  (early = first half of the measured window, late = second half)");
    println!(
        "  A fresh DISABLE      : early {a_early:>6} late {a_late:>6} us/frame, {a_bytes:>8} B/AU"
    );
    println!(
        "  B fresh TWO_FORCED   : early {b_early:>6} late {b_late:>6} us/frame, {b_bytes:>8} B/AU"
    );
    println!(
        "  C DISABLE→TWO in situ: early {c_early:>6} late {c_late:>6} us/frame, {c_bytes:>8} B/AU"
    );
    if c_early > c_late + c_late / 8 {
        println!(
            "  ⇒ leg C SETTLES ({c_early} → {c_late} us): the in-place switch is not \
             instantaneous, so a whole-window median understates it."
        );
    }

    let want_bytes = (BPS / 60 / 8) as usize;
    if a_bytes * 4 < want_bytes {
        println!(
            "  ⚠ INCONCLUSIVE on content: {a_bytes} B/AU is far below the {want_bytes} B/AU \
             CBR quota — rate control ran out of things to code, so these legs are not the \
             high-bits/frame regime the field case is in."
        );
    }
    let (near_b, near_a) = (c_us.abs_diff(b_us), c_us.abs_diff(a_us));
    println!(
        "  ⇒ C is nearer {} (|C-B|={near_b} vs |C-A|={near_a}) — {}",
        if near_b < near_a { "B" } else { "A" },
        if near_b < near_a {
            "the in-place split switch TOOK EFFECT"
        } else {
            "the driver appears to have IGNORED the in-place split change"
        }
    );

    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
    let _ = (a_bytes, b_bytes, c_bytes);
}

/// Hardware: can `(split, sub-frame)` move as a pair in place, IDR-free?
/// `reconfigure_bitrate` does not recompute `subframe_chunks` — a caller flipping
/// sub-frame must clear that latch or `poll_chunk` busy-polls.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_split_subframe_pair_reconfigure() {
    use nv::NV_ENC_SPLIT_ENCODE_MODE as M;
    const W: u32 = 1920;
    const H: u32 = 1080;
    const BPS: u64 = 40_000_000;
    let disable = M::NV_ENC_SPLIT_DISABLE_MODE as u32;
    let two = M::NV_ENC_SPLIT_TWO_FORCED_MODE as u32;

    // Split-disabled; sub-frame at the caps-gated default.
    set_env("PUNKTFUNK_SPLIT_ENCODE", "0");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        BPS,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let submit_and_poll = |enc: &mut NvencCudaEncoder, range: std::ops::Range<u32>| {
        let (mut aus, mut keyframes) = (0usize, 0usize);
        for i in range {
            let frame = nv12_frame(W, H, i);
            enc.submit_indexed(&frame, i).expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                aus += 1;
                keyframes += au.keyframe as usize;
            }
        }
        (aus, keyframes)
    };

    let (aus, kfs) = submit_and_poll(&mut enc, 0..4);
    assert!(aus > 0 && kfs == 1, "opening IDR then steady P-frames");
    println!(
        "S1c: opened split={} subframe_on={} subframe_chunks={} chunked_poll={}",
        enc.s.split_mode,
        enc.s.subframe_on,
        enc.s.subframe_chunks,
        enc.supports_chunked_poll()
    );
    if !enc.s.subframe_on {
        println!(
            "S1c SKIPPED: sub-frame is off at open on this GPU/driver, so there is no pair to \
             flip — the arbitration reduces to S1a's plain split switch here."
        );
        remove_env("PUNKTFUNK_SPLIT_ENCODE");
        return;
    }

    // Clear the chunked-poll latch with the sub-frame flag, or `poll_chunk` outlives it.
    enc.s.split_mode = two;
    enc.s.subframe_on = false;
    enc.s.subframe_chunks = false;
    let accepted = enc.reconfigure_bitrate(BPS);
    println!("S1c: (DISABLE,sub-frame on) → (TWO_FORCED,sub-frame off) accepted = {accepted}");

    if accepted {
        let (aus, kfs) = submit_and_poll(&mut enc, 4..8);
        assert!(aus > 0, "no AUs after the pair flip");
        assert!(
            !enc.supports_chunked_poll(),
            "chunked poll must be disarmed once sub-frame is off — a stale latch makes \
             poll_chunk busy-poll its whole budget every AU"
        );
        println!(
            "S1c VERDICT: {}",
            if kfs == 0 {
                "PASS — the split×sub-frame PAIR moves in place with NO IDR"
            } else {
                "FAIL — pair flip forced an IDR"
            }
        );

        // Reverse pair (de-escalation).
        enc.s.split_mode = disable;
        enc.s.subframe_on = true;
        enc.s.subframe_chunks = enc.s.slices >= 2 && !enc.s.retrieving();
        let back = enc.reconfigure_bitrate(BPS);
        let kfs_back = if back {
            submit_and_poll(&mut enc, 8..12).1
        } else {
            usize::MAX
        };
        println!("S1c: reverse pair flip accepted = {back}, keyframes after = {kfs_back}");
    } else {
        println!(
            "S1c VERDICT: FAIL — driver REJECTED the pair flip. Split can still move alone \
             (S1a), so a WP3 arbitration would have to keep sub-frame fixed for the session \
             and only arbitrate split within that."
        );
        enc.s.split_mode = disable;
        enc.s.subframe_on = true;
    }

    enc.flush().ok();
    remove_env("PUNKTFUNK_SPLIT_ENCODE");
}

/// Hardware: does plain AUTO + default-on sub-frame actually split? HEVC split is
/// unsupported with sub-frame, so AUTO may mean "never split". Time AUTO vs DISABLE vs
/// TWO_FORCED at 4K (pixel-proportional; VRAM is zeroed).
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_auto_split_with_subframe() {
    use std::time::Instant;
    const W: u32 = 3840;
    const H: u32 = 2160;
    const BPS: u64 = 400_000_000;
    const WARMUP: u32 = 8;
    const MEASURED: u32 = 24;

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let frames: Vec<CapturedFrame> = (0..4).map(|i| nv12_frame(W, H, i)).collect();

    // `split: None` = unset = plain AUTO. Env `1` is AUTO_FORCED, which disarms sub-frame.
    let run = |split: Option<&str>, subframe: Option<&str>| -> (u128, bool) {
        match split {
            Some(v) => set_env("PUNKTFUNK_SPLIT_ENCODE", v),
            None => remove_env("PUNKTFUNK_SPLIT_ENCODE"),
        }
        match subframe {
            Some(v) => set_env("PUNKTFUNK_NVENC_SUBFRAME", v),
            None => remove_env("PUNKTFUNK_NVENC_SUBFRAME"),
        }
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            W,
            H,
            60,
            BPS,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");
        let mut times = Vec::new();
        for i in 0..(WARMUP + MEASURED) {
            let t0 = Instant::now();
            enc.submit_indexed(&frames[(i % 4) as usize], i)
                .expect("submit");
            while enc.poll().expect("poll").is_some() {}
            if i >= WARMUP {
                times.push(t0.elapsed().as_micros());
            }
        }
        let sub = enc.s.subframe_on;
        enc.flush().ok();
        times.sort_unstable();
        (times[times.len() / 2], sub)
    };

    // Unset env: 4K60 8-bit is below SPLIT_FORCE_PIXEL_RATE → plain AUTO. Sub-frame must
    // stay on or this is not the fleet shape.
    let (auto_us, auto_sub) = run(None, None);
    let (dis_us, dis_sub) = run(Some("0"), None);
    let (two_us, two_sub) = run(Some("2"), Some("0"));
    // AUTO with sub-frame off: retiring AUTO would also change that shape.
    let (auto_nosub_us, auto_nosub_sub) = run(None, Some("0"));

    println!("D5 confirm @ {W}x{H}@60 HEVC 8-bit:");
    println!("  AUTO (unset) + sub-frame({auto_sub}) : {auto_us:>6} us/frame");
    println!("  DISABLE      + sub-frame({dis_sub}) : {dis_us:>6} us/frame");
    println!("  TWO_FORCED,   no sub-frame({two_sub}): {two_us:>6} us/frame");
    println!("  AUTO (unset), no sub-frame({auto_nosub_sub}): {auto_nosub_us:>6} us/frame");
    println!(
        "  ⇒ with sub-frame OFF, AUTO is nearer {} — retiring the AUTO arm {}",
        if auto_nosub_us.abs_diff(two_us) < auto_nosub_us.abs_diff(dis_us) {
            "TWO_FORCED (it DOES split)"
        } else {
            "DISABLE (it does not split either way)"
        },
        if auto_nosub_us.abs_diff(two_us) < auto_nosub_us.abs_diff(dis_us) {
            "would LOSE a real split on sub-frame-off sessions"
        } else {
            "is behaviour-neutral"
        }
    );
    assert!(
        auto_sub,
        "the AUTO leg resolved sub-frame OFF — it is not testing D5's fleet shape"
    );
    let (near_dis, near_two) = (auto_us.abs_diff(dis_us), auto_us.abs_diff(two_us));
    println!(
        "  ⇒ AUTO sits nearer {} (|A-D|={near_dis} vs |A-T|={near_two}) — D5 {}",
        if near_dis < near_two {
            "DISABLE"
        } else {
            "TWO"
        },
        if near_dis < near_two {
            "CONFIRMED: AUTO + sub-frame does NOT split; the resolver's AUTO arm is dead"
        } else {
            "REFUTED: AUTO does engage the second engine even with sub-frame on"
        }
    );

    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
}

/// Hardware: split ceiling. A refused mode falls back to DISABLE, not an error. Timing
/// tells whether an accepted mode actually used more engines.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_split_hardware_max() {
    use nv::NV_ENC_SPLIT_ENCODE_MODE as M;
    use std::time::Instant;
    const W: u32 = 3840;
    const H: u32 = 2160;
    const BPS: u64 = 400_000_000;
    const WARMUP: u32 = 8;
    const MEASURED: u32 = 24;

    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let frames: Vec<CapturedFrame> = (0..4).map(|i| nv12_frame(W, H, i)).collect();

    // (opened mode, p50 µs, engines).
    let run = |split: &str| -> (u32, u128, i32) {
        set_env("PUNKTFUNK_SPLIT_ENCODE", split);
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            W,
            H,
            60,
            BPS,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");
        let mut times = Vec::new();
        for i in 0..(WARMUP + MEASURED) {
            let t0 = Instant::now();
            enc.submit_indexed(&frames[(i % 4) as usize], i)
                .expect("submit");
            while enc.poll().expect("poll").is_some() {}
            if i >= WARMUP {
                times.push(t0.elapsed().as_micros());
            }
        }
        // SAFETY: live session; `get_cap` returns 0 on driver error.
        let engines = unsafe {
            enc.s.get_cap(
                enc.s.handle(),
                nv::NV_ENC_CAPS::NV_ENC_CAPS_NUM_ENCODER_ENGINES,
            )
        };
        let opened = enc.s.split_mode;
        enc.flush().ok();
        times.sort_unstable();
        (opened, times[times.len() / 2], engines)
    };

    println!("split ceiling probe @ {W}x{H}@60 HEVC 8-bit:");
    let mut baseline = None;
    // Env `0` selects DISABLE (enum 15), not the integer 0.
    for (label, env, want) in [
        ("DISABLE     ", "0", M::NV_ENC_SPLIT_DISABLE_MODE as u32),
        ("AUTO_FORCED ", "1", M::NV_ENC_SPLIT_AUTO_FORCED_MODE as u32),
        ("TWO_FORCED  ", "2", M::NV_ENC_SPLIT_TWO_FORCED_MODE as u32),
        (
            "THREE_FORCED",
            "3",
            M::NV_ENC_SPLIT_THREE_FORCED_MODE as u32,
        ),
    ] {
        let (opened, us, engines) = run(env);
        let honoured = opened == want;
        let vs = match baseline {
            None => {
                baseline = Some(us);
                String::new()
            }
            Some(b) => format!("  ({:.2}× vs DISABLE)", b as f64 / us as f64),
        };
        println!(
            "  req {label} → opened_mode={opened:<2} {} {us:>6} us/frame{vs}  [engines={engines}]",
            if honoured { "HONOURED" } else { "FELL BACK" }
        );
    }
    println!(
        "  note: opened_mode 15 = DISABLE (the backend's rejection fallback); a mode that is \
         HONOURED but no faster than DISABLE was accepted and did nothing."
    );

    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
}

/// Hardware: live split arbitration at 4K. Sub-frame off so the no-trade gate arms.
/// Must settle with zero extra IDRs and cache a splitting arm.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_split_arbitration_converges() {
    const W: u32 = 3840;
    const H: u32 = 2160;
    let disable = nv::NV_ENC_SPLIT_ENCODE_MODE::NV_ENC_SPLIT_DISABLE_MODE as u32;

    set_env("PUNKTFUNK_NVENC_SPLIT_ARBITRATE", "1");
    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    remove_env("PUNKTFUNK_SPLIT_ENCODE");

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let frames: Vec<CapturedFrame> = (0..4).map(|i| nv12_frame(W, H, i)).collect();
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        400_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let mut keyframes = 0usize;
    let mut aus = 0usize;
    // Measure + settle + measure, with slack.
    for i in 0..140u32 {
        enc.submit_indexed(&frames[(i % 4) as usize], i)
            .expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            aus += 1;
            keyframes += au.keyframe as usize;
        }
    }
    let final_mode = enc.s.split_mode;
    let still_arbitrating = enc.s.arbiter.is_some();
    let verdict = cached_split_verdict(&enc.s.split_key());
    let enc_engines = enc.s.encoder_engines;
    enc.flush().ok();

    println!(
        "arbitration: {aus} AUs, {keyframes} keyframes, final split_mode={final_mode}, \
         cached verdict={verdict:?}, still running={still_arbitrating}"
    );
    assert!(aus > 100, "not enough AUs to complete an arbitration");
    assert!(
        !still_arbitrating,
        "arbitration did not finish in 140 frames"
    );
    assert_eq!(
        keyframes, 1,
        "THE POINT OF THIS DESIGN: arbitration must cost ZERO extra IDRs — only the session's \
         opening one"
    );
    assert_eq!(
        verdict,
        Some(final_mode),
        "the winning arm must be cached so later sessions skip the experiment"
    );
    assert_ne!(
        final_mode, disable,
        "at 4K with two engines a splitting arm is ~2x faster, so single-engine must not win"
    );
    // 4K60 is under SPLIT_FORCE_PIXEL_RATE (AUTO vs widest). Single-engine must not win.
    println!(
        "  (incumbent was the static rule's choice; challenger was mode {})",
        max_forced_split_mode(enc_engines)
    );

    remove_env("PUNKTFUNK_NVENC_SPLIT_ARBITRATE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
    // Process-global cache would steer later tests that open this config with split unset.
    super::super::nvenc_core::clear_split_verdicts();
}

/// Hardware: Main10 split A/B (packed RGB10). Sub-frame off. Reports; both outcomes
/// are legitimate. `PF_AB_MODE` can retarget the operating point.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually (Ada .181 vs Blackwell .21)"]
fn nvenc_cuda_main10_split_ab() {
    use std::time::Instant;
    const BPS: u64 = 400_000_000;
    const WARMUP: u32 = 12;
    const MEASURED: u32 = 32;
    // `PF_AB_MODE=WxHxFPS` retargets; default 4K60.
    let (w, h, fps) = std::env::var("PF_AB_MODE")
        .ok()
        .and_then(|s| {
            let p: Vec<u32> = s.split('x').filter_map(|v| v.parse().ok()).collect();
            (p.len() == 3).then(|| (p[0], p[1], p[2]))
        })
        .unwrap_or((3840, 2160, 60));

    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    // Packed 10-bit: `bit_depth`/`hdr` are derived from the input, not the args.
    let frames: Vec<CapturedFrame> = (0..4).map(|i| rgb10_frame(w, h, i)).collect();

    let run = |split: &str| -> (u128, u8, usize) {
        set_env("PUNKTFUNK_SPLIT_ENCODE", split);
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::X2Rgb10,
            w,
            h,
            fps,
            BPS,
            true,
            10,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");
        let (mut times, mut bytes) = (Vec::new(), Vec::new());
        for i in 0..(WARMUP + MEASURED) {
            let t0 = Instant::now();
            enc.submit_indexed(&frames[(i % 4) as usize], i)
                .expect("submit");
            let mut got = 0usize;
            while let Some(au) = enc.poll().expect("poll") {
                got = au.data.len();
            }
            if i >= WARMUP {
                times.push(t0.elapsed().as_micros());
                bytes.push(got);
            }
        }
        let depth = enc.s.bit_depth;
        let opened = enc.s.split_mode;
        enc.flush().ok();
        times.sort_unstable();
        bytes.sort_unstable();
        println!(
            "    (opened split_mode={opened}, derived bit_depth={depth}, \
             {} B/AU)",
            bytes[bytes.len() / 2]
        );
        (times[times.len() / 2], depth, bytes[bytes.len() / 2])
    };

    println!(
        "Main10 split A/B @ {w}x{h}@{fps} HEVC 10-bit, {} Mbps:",
        BPS / 1_000_000
    );
    let (single_us, d1, _) = run("0");
    println!("  single-engine : {single_us:>6} us/frame");
    let (split_us, d2, _) = run("2");
    println!("  forced 2-way  : {split_us:>6} us/frame");
    assert_eq!(d1, 10, "leg 1 did not derive a 10-bit session");
    assert_eq!(d2, 10, "leg 2 did not derive a 10-bit session");
    let ratio = single_us as f64 / split_us.max(1) as f64;
    println!(
        "  ⇒ split is {ratio:.2}× the single-engine rate — {}",
        if ratio > 1.15 {
            "split WINS for Main10 here; the 2.7x-slower datapoint does NOT generalise"
        } else if ratio < 0.87 {
            "split LOSES for Main10 — the veto was right and must come back, scoped"
        } else {
            "a wash; neither arm is clearly better for Main10 here"
        }
    );

    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
}

/// Hardware: bits/frame curve. Zeroed VRAM only measures pixel-proportional cost.
/// [`noise_nv12_frame`] supplies entropy. Print B/AU next to every timing.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually (Ada .181 / Blackwell .21)"]
fn nvenc_cuda_bits_per_frame_curve() {
    use std::time::Instant;
    const WARMUP: u32 = 10;
    const MEASURED: u32 = 24;
    let (w, h, fps) = std::env::var("PF_AB_MODE")
        .ok()
        .and_then(|s| {
            let p: Vec<u32> = s.split('x').filter_map(|v| v.parse().ok()).collect();
            (p.len() == 3).then(|| (p[0], p[1], p[2]))
        })
        .unwrap_or((3840, 2160, 60));

    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    // Sweep spatial detail, not nominal bitrate. Pure noise overshoots any low target;
    // the x-axis is bits/frame actually produced.
    let bps: u64 = 600_000_000;
    println!(
        "bits/frame curve @ {w}x{h}@{fps} HEVC 8-bit, REAL content, {} Mbps cap:",
        bps / 1_000_000
    );
    println!("  detail | ACTUAL bits/frame |   single |  split-2 | ratio");
    for block in [64usize, 32, 16, 8, 4, 1] {
        let frames: Vec<CapturedFrame> = (0..4).map(|i| noise_nv12_frame(w, h, i, block)).collect();
        let run = |split: &str| -> (u128, usize) {
            set_env("PUNKTFUNK_SPLIT_ENCODE", split);
            let mut enc = NvencCudaEncoder::open(
                Codec::H265,
                PixelFormat::Nv12,
                w,
                h,
                fps,
                bps,
                true,
                8,
                false,
                ChromaFormat::Yuv420,
                false,
                4,
                true,
                &Knobs::from_env(),
            )
            .expect("open NVENC CUDA session");
            let (mut times, mut bytes) = (Vec::new(), Vec::new());
            for i in 0..(WARMUP + MEASURED) {
                let t0 = Instant::now();
                enc.submit_indexed(&frames[(i % 4) as usize], i)
                    .expect("submit");
                let mut got = 0usize;
                while let Some(au) = enc.poll().expect("poll") {
                    got = au.data.len();
                }
                if i >= WARMUP {
                    times.push(t0.elapsed().as_micros());
                    bytes.push(got);
                }
            }
            enc.flush().ok();
            times.sort_unstable();
            bytes.sort_unstable();
            (times[times.len() / 2], bytes[bytes.len() / 2])
        };
        let (s_us, s_bytes) = run("0");
        let (p_us, _) = run("2");
        println!(
            "  {block:>5}px | {:>10.2} Mbit    | {s_us:>6}us | {p_us:>6}us | {:>4.2}×",
            s_bytes as f64 * 8.0 / 1e6,
            s_us as f64 / p_us.max(1) as f64
        );
    }

    remove_env("PUNKTFUNK_SPLIT_ENCODE");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
}

/// Pre-session / nonsense RFI declines. Skips if the NVENC `.so` is absent.
#[test]
fn rfi_declines_impossible_ranges() {
    let Ok(mut enc) = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        1920,
        1080,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    ) else {
        eprintln!("skipping rfi_declines_impossible_ranges: NVENC unavailable (no NVIDIA driver)");
        return;
    };
    // Lazy init: no session yet.
    assert!(!enc.invalidate_ref_frames(0, 0), "no session → decline");
    assert!(!enc.invalidate_ref_frames(10, 5), "first > last → decline");
    assert!(
        !enc.invalidate_ref_frames(-1, 3),
        "negative first → decline"
    );
}

fn open_h265() -> NvencCudaEncoder {
    NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        1280,
        720,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA encoder")
}

/// Hardware: cycle codecs in one process; every leg must open and encode.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_codec_switch_reopen() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    for (leg, codec) in [
        Codec::H265,
        Codec::Av1,
        Codec::H265,
        Codec::H264,
        Codec::H265,
    ]
    .into_iter()
    .enumerate()
    {
        let mut enc = NvencCudaEncoder::open(
            codec,
            PixelFormat::Nv12,
            W,
            H,
            60,
            20_000_000,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open");
        for f in 0..4u32 {
            let frame = nv12_frame(W, H, f);
            enc.submit_indexed(&frame, f)
                .unwrap_or_else(|e| panic!("leg {leg} {codec:?} submit failed: {e:#}"));
            while enc.poll().expect("poll").is_some() {}
        }
        drop(enc);
    }
    println!("nvenc_cuda codec-switch: 5 legs across H265/AV1/H264, all clean");
}

/// Hardware: the H.264 stream through the client's planner, one AU in, one picture
/// out. 1920x1200 is level 5, where an unstated reorder bound is 12 pictures.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_h264_shows_each_picture_in_its_own_au() {
    const W: u32 = 1920;
    const H: u32 = 1200;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H264,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let mut planner = pf_vaapi::H264Planner::new();
    let mut stored = Vec::new();
    let mut lags = Vec::new();
    for i in 0..40u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("submit");
        while let Some(au) = enc.poll().expect("poll") {
            let plan = planner.plan_au(&au.data).expect("plan");
            if stored.is_empty() {
                let vui = &plan.sps.vui_parameters;
                println!(
                    "sps: level={:?} poc_type={} refs={} restriction={} reorder={} dpb={}",
                    plan.sps.level_idc,
                    plan.sps.pic_order_cnt_type,
                    plan.sps.max_num_ref_frames,
                    vui.bitstream_restriction_flag,
                    vui.max_num_reorder_frames,
                    vui.max_dec_frame_buffering,
                );
            }
            stored.push(plan.dpb.stored.expect("stored"));
            for shown in &plan.dpb.outputs {
                let decoded_at = stored.iter().position(|id| id == shown).expect("known");
                lags.push(stored.len() - 1 - decoded_at);
            }
        }
    }
    enc.flush().ok();
    println!("{} AUs planned, output lags {lags:?}", stored.len());
    assert!(stored.len() >= 30, "only {} AUs produced", stored.len());
    assert_eq!(lags, vec![0; stored.len()]);
}

/// Hardware: a one-reference session states one reference picture, sends no anchor and answers a
/// loss with an IDR. Each stream lands in the temp dir for a decoder that is strict about it.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_single_reference_session() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    const STRIDE: usize = W as usize + 600;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let cell = |x: usize, y: usize| ((x / 8 * 37) ^ (y / 8 * 91)).wrapping_mul(0x9E37_79B1) >> 13;
    let texture: Vec<u8> = (0..STRIDE * H as usize)
        .map(|at| cell(at % STRIDE, at / STRIDE) as u8)
        .collect();
    for codec in [Codec::H264, Codec::H265, Codec::Av1] {
        for single in [false, true] {
            let mut enc = NvencCudaEncoder::open(
                codec,
                PixelFormat::Nv12,
                W,
                H,
                60,
                20_000_000,
                true,
                8,
                false,
                ChromaFormat::Yuv420,
                false,
                1,
                true,
                &Knobs::from_env(),
            )
            .expect("open NVENC CUDA session");
            enc.set_single_reference(single);
            let (mut stream, mut refs) = (Vec::new(), None);
            for i in 0..300u32 {
                let frame = panned_nv12_frame(W, H, i, &texture, STRIDE);
                enc.submit_indexed(&frame, i).expect("submit");
                while let Some(au) = enc.poll().expect("poll") {
                    assert_eq!(au.keyframe, i == 0, "{codec:?} frame {i}");
                    if refs.is_none() {
                        refs = stated_references(codec, &au.data);
                    }
                    stream.extend_from_slice(&au.data);
                }
            }
            println!("{codec:?} single={single}: references {refs:?}");
            if codec != Codec::Av1 {
                assert_eq!(refs == Some(1), single, "{codec:?}: {refs:?}");
            }
            assert_eq!(enc.caps().supports_rfi, !single, "{codec:?}");
            assert_eq!(enc.invalidate_ref_frames(297, 298), !single, "{codec:?}");
            let name = format!("pf-refs-{}-{single}.bin", codec.as_str());
            std::fs::write(std::env::temp_dir().join(name), stream).expect("write the stream");
        }
    }
}

/// A frame cut from `texture`, whose rows are `stride` bytes, two pixels further each time.
/// A strict decoder passes a blank picture whatever its slice names, so the test needs detail.
fn panned_nv12_frame(w: u32, h: u32, i: u32, texture: &[u8], stride: usize) -> CapturedFrame {
    let frame = nv12_frame(w, h, i);
    let FramePayload::Cuda(buf) = &frame.payload else {
        unreachable!("a device frame")
    };
    let (uv_ptr, uv_pitch) = buf.uv().expect("NV12 buffer has a UV plane");
    let (w, h, shift) = (w as usize, h as usize, i as usize * 2);
    let rows = texture.chunks_exact(stride).take(h);
    let y: Vec<u8> = rows.flat_map(|row| &row[shift..][..w]).copied().collect();
    // SAFETY: `buf` is the live `w`×`h` NV12 allocation of `frame`, UV at `uv_pitch`; the caller
    // made the shared context current. `y` holds `h` rows, and the UV plane reads half of them.
    unsafe {
        pf_zerocopy::cuda::write_plane_from_host(buf.ptr, buf.pitch, &y, w, h).expect("Y plane");
        pf_zerocopy::cuda::write_plane_from_host(uv_ptr, uv_pitch, &y, w, h / 2).expect("UV plane");
    }
    frame
}

/// The reference pictures the parameter sets of `au` tell a decoder to keep. AV1 states none.
fn stated_references(codec: Codec, au: &[u8]) -> Option<u32> {
    match codec {
        Codec::H264 => {
            let plan = pf_vaapi::H264Planner::new().plan_au(au).expect("plan");
            Some(u32::from(plan.sps.max_num_ref_frames))
        }
        Codec::H265 => {
            let plan = pf_vaapi::H265Planner::new().plan_au(au).expect("plan");
            Some(u32::from(plan.sps.max_dec_pic_buffering_minus1[0]))
        }
        Codec::Av1 | Codec::PyroWave => None,
    }
}

/// Hardware: drop with encodes in flight, then a fresh session must still open.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_dirty_teardown_reopen() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    for round in 0..3 {
        let mut enc = open_h265();
        for f in 0..4u32 {
            let frame = nv12_frame(W, H, f);
            enc.submit_indexed(&frame, f)
                .unwrap_or_else(|e| panic!("round {round} submit {f} failed: {e:#}"));
        }
        drop(enc); // pending encodes still in flight
    }
    let mut enc = open_h265();
    let frame = nv12_frame(W, H, 0);
    enc.submit_indexed(&frame, 0)
        .expect("reopen after dirty teardowns");
    while enc.poll().expect("poll").is_some() {}
    println!("nvenc_cuda dirty-teardown: 3 dirty drops, reopen clean");
}

/// Hardware: exhaust the concurrent-session cap, assert open fails, free slots, rebuild
/// in place and produce an AU.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_open_failure_diagnosis_and_recovery() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    try_api().expect("nvenc api");
    let shared = cuda::context().expect("shared ctx");

    let open_raw = |device: *mut c_void| -> (nv::NVENCSTATUS, *mut c_void) {
        let mut params = nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
            version: nv::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
            deviceType: nv::NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
            device,
            apiVersion: nv::NVENCAPI_VERSION,
            ..Default::default()
        };
        let mut enc: *mut c_void = ptr::null_mut();
        // SAFETY: live params / out-param across the sync call.
        let st = unsafe { (api().open_encode_session_ex)(&mut params, &mut enc) };
        (st, enc)
    };

    // Hold sessions until open fails.
    let mut held = Vec::new();
    loop {
        let (st, enc) = open_raw(shared);
        if st != nv::NVENCSTATUS::NV_ENC_SUCCESS {
            if !enc.is_null() {
                // SAFETY: destroy failed-open residue (NVENC docs).
                unsafe {
                    let _ = (api().destroy_encoder)(enc);
                }
            }
            break;
        }
        held.push(enc);
    }
    assert!(!held.is_empty(), "expected a finite session cap");

    // Caps-probe open must fail while the cap is exhausted.
    let mut enc = open_h265();
    let frame = nv12_frame(W, H, 0);
    let err = enc
        .submit_indexed(&frame, 0)
        .expect_err("submit must fail while the cap is exhausted");
    println!("at-cap error (self-diagnosis logged alongside): {err:#}");

    // Slots freed → same encoder rebuilds in place.
    for e in held {
        // SAFETY: successful raw open; destroy once.
        unsafe {
            let _ = (api().destroy_encoder)(e);
        }
    }
    assert!(enc.reset(), "in-place reset must be available");
    let frame = nv12_frame(W, H, 1);
    enc.submit_indexed(&frame, 1)
        .expect("rebuild after the transient cleared");
    let mut got = false;
    while enc.poll().expect("poll").is_some() {
        got = true;
    }
    assert!(got, "recovered encoder must produce an AU");
    println!("nvenc_cuda open-failure recovery: cap hit → diagnosed → recovered in place");
}

/// Hardware: stream-ordered submit must arm on a default-env session. A silent fallback
/// still encodes — no other test would notice.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_stream_ordered_arms() {
    const W: u32 = 640;
    const H: u32 = 360;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    // Operator opt-out / two-thread mode: skip, don't fail.
    if !Knobs::from_env().nvenc_stream_ordered || async_retrieve_requested() {
        println!("skipped: stream-ordered submit disabled by env");
        return;
    }
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        8_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let frame = nv12_frame(W, H, 0);
    enc.submit_indexed(&frame, 0).expect("submit");
    let au = enc.poll().expect("poll").expect("AU");
    assert!(au.keyframe, "opening AU must be the session IDR");
    assert!(
        enc.stream_ordered(),
        "IO-stream binding must arm on a default-env session (NvEncSetIOCudaStreams rejected?)"
    );
    assert!(
        !enc.io_stream.is_null(),
        "the boxed CUstream must be held while armed"
    );
}

/// Queue a convert-timeline wait nothing will signal, as a worker that died mid-pass leaves.
fn wedge_copy_stream(enc: &mut NvencCudaEncoder) {
    const NEVER: u64 = 1_000;
    let mut worker = pf_zerocopy::Importer::new_for_capture(true).expect("in-process importer");
    let fd = worker.convert_timeline().expect("convert timeline fd");
    let sem = cuda::ExternalSemaphore::import_timeline_fd(fd).expect("import the timeline");
    sem.wait(NEVER).expect("queue the wait");
    enc.worker = Some(worker);
    enc.convert_sem = Some(sem);
    enc.convert_waited = NEVER;
    assert!(
        cuda::copy_stream_sync_deadline(std::time::Duration::from_millis(50)).is_err(),
        "the unsignalled wait must hold the copy stream"
    );
}

/// Hardware: a stuck fused-pass wait on the stream NVENC is bound to. Releasing the
/// semaphore retires the worker and frees the stream; the session keeps encoding. A poll over
/// an encode behind a second stuck wait fails in time, and a teardown over a third returns.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_stuck_fused_wait_releases() {
    const W: u32 = 640;
    const H: u32 = 360;
    set_env("PUNKTFUNK_ZEROCOPY_INPROC", "1");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if !Knobs::from_env().nvenc_stream_ordered || async_retrieve_requested() {
        println!("skipped: stream-ordered submit disabled by env");
        return;
    }
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        8_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    enc.submit_indexed(&nv12_frame(W, H, 0), 0).expect("submit");
    enc.poll().expect("poll").expect("AU");
    assert!(
        enc.stream_ordered(),
        "IO streams must be bound to the copy stream"
    );

    wedge_copy_stream(&mut enc);
    let t = std::time::Instant::now();
    enc.release_convert_sem();
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "release must not hang"
    );
    assert!(enc.convert_sem.is_none() && enc.worker.is_none());
    cuda::copy_stream_sync_deadline(std::time::Duration::from_millis(100))
        .expect("the copy stream drains once the wait is satisfied");
    for i in 1..5 {
        enc.submit_indexed(&nv12_frame(W, H, i), i)
            .expect("submit after release");
        enc.poll().expect("poll").expect("AU after release");
    }

    wedge_copy_stream(&mut enc);
    enc.pass_due = Some(pass_due(0x5007, std::time::Duration::ZERO));
    enc.submit_indexed(&nv12_frame(W, H, 5), 5)
        .expect("submit behind the stuck wait");
    let t = std::time::Instant::now();
    assert!(enc.poll().is_err(), "the pass never lands");
    assert!(
        t.elapsed() < std::time::Duration::from_secs(4),
        "poll must not hang"
    );
    assert!(enc.reset(), "the session rebuilds");
    enc.submit_indexed(&nv12_frame(W, H, 6), 6)
        .expect("submit after the reset");
    enc.poll().expect("poll").expect("AU after the reset");

    wedge_copy_stream(&mut enc);
    let t = std::time::Instant::now();
    drop(enc);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(3),
        "teardown must not hang"
    );
    remove_env("PUNKTFUNK_ZEROCOPY_INPROC");
}

/// Hardware: another input format under a pipelined session with two encodes in flight. The
/// submit that rebuilds the session loses neither: three frames in, three access units out.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_a_format_change_keeps_the_encodes_in_flight() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if async_retrieve_vetoed() {
        println!("skipped: pipelined retrieve vetoed by env");
        return;
    }
    let mut enc = open_h265();
    enc.set_pipelined(true);
    for i in 0..2 {
        enc.submit_indexed(&nv12_frame(W, H, i), i).expect("submit");
    }
    let mut packed = nv12_frame(W, H, 2);
    packed.format = PixelFormat::Bgrx;
    packed.payload = FramePayload::Cuda(
        DeviceBuffer::alloc(PlaneLayout::Packed32, W, H).expect("alloc a packed buffer"),
    );
    enc.submit_indexed(&packed, 2).expect("submit packed RGB");
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut pts = Vec::new();
    while pts.len() < 3 {
        assert!(std::time::Instant::now() < limit, "access units: {pts:?}");
        match enc.poll().expect("poll") {
            Some(au) => pts.push(au.pts_ns),
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    assert_eq!(pts, [0, 16_666_667, 33_333_334]);
}

/// Hardware: an encoder that must draw a pointer knows at open whether it can. With no Vulkan
/// device to be had its caps say so before the first frame, while there is time to have the
/// capture draw it.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_caps_know_the_cursor_blend_at_open() {
    let open = || {
        NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            640,
            360,
            60,
            8_000_000,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            true,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA encoder")
    };
    let enc = open();
    assert!(enc.vk_blend.is_some() && enc.caps().blends_cursor);
    drop(enc);
    let nowhere = "/nonexistent/icd.json";
    let _env = env_guard(&[("VK_DRIVER_FILES", nowhere), ("VK_ICD_FILENAMES", nowhere)]);
    assert!(!open().caps().blends_cursor, "no Vulkan device, no pointer");
}

/// Hardware: cursor frames stay on the stream-ordered path (`blend_ref_ordered`, ticket
/// +2 per frame), including a bitmap change and per-frame moves.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_cursor_blend_stream_ordered() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    // Operator opt-out / two-thread mode: skip, don't fail.
    if !Knobs::from_env().nvenc_stream_ordered || async_retrieve_requested() {
        println!("skipped: stream-ordered submit disabled by env");
        return;
    }
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        8_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        true, // Vulkan slot ring + blend
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let cursor = |serial: u64, x: i32, y: i32| pf_frame::CursorOverlay {
        x,
        y,
        w: 32,
        h: 32,
        rgba: std::sync::Arc::new(vec![0xFF; 32 * 32 * 4]),
        serial,
        hot_x: 0,
        hot_y: 0,
        visible: true,
    };
    let mut aus = 0usize;
    for i in 0..6u32 {
        let mut frame = nv12_frame(W, H, i);
        // Serial flip at frame 3 (upload quiesce); position moves every frame.
        frame.cursor = Some(cursor(
            if i < 3 { 1 } else { 2 },
            40 + i as i32 * 9,
            60 + i as i32 * 5,
        ));
        enc.submit_indexed(&frame, i).expect("submit cursor frame");
        while enc.poll().expect("poll").is_some() {
            aus += 1;
        }
    }
    assert_eq!(aus, 6, "every cursor frame must deliver an AU");
    assert!(
        enc.stream_ordered(),
        "IO-stream binding must arm on a default-env session"
    );
    let vk = enc
        .vk_blend
        .as_ref()
        .expect("Vulkan slot blend must come up on an RTX box");
    assert!(
        vk.ordered_ready(),
        "timeline semaphore must export to CUDA on this driver"
    );
    assert_eq!(
        vk.ordered_ticket(),
        12,
        "all 6 cursor blends must take the ordered path (2 timeline values each)"
    );
    println!(
        "nvenc_cuda cursor stream-ordered: 6 cursor AUs, ticket={}",
        vk.ordered_ticket()
    );
}

/// Hardware: `set_pipelined(true)` takes the IO streams off the copy stream, spawns the
/// retrieve thread and keeps delivering AUs on the same session: none of them is an IDR.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_pipelined_escalation() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if async_retrieve_vetoed() {
        println!("skipped: PUNKTFUNK_NVENC_ASYNC=0 vetoes the escalation");
        return;
    }
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        8_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    for i in 0..3u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("submit");
        enc.poll().expect("poll").expect("AU");
    }
    assert!(!enc.s.retrieving(), "session starts sync");
    assert!(enc.set_pipelined(true), "escalation must be accepted");
    let mut aus = 0usize;
    let mut any_key = false;
    for i in 3..13u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i)
            .expect("submit post-escalation");
        while let Some(au) = enc.poll().expect("poll") {
            any_key |= au.keyframe;
            aus += 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    // Bounded drain of the pipelined tail.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while aus < 10 && std::time::Instant::now() < deadline {
        if let Some(au) = enc.poll().expect("poll") {
            any_key |= au.keyframe;
            aus += 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        enc.s.retrieving(),
        "retrieve thread must be live after escalation"
    );
    assert!(
        !enc.stream_ordered(),
        "IO-stream binding must be gone in pipelined mode"
    );
    assert_eq!(aus, 10, "every post-escalation frame must deliver an AU");
    assert!(enc.live_switch, "the driver refused to move the IO streams");
    assert!(!any_key, "the escalation rebuilt the session");
}

/// `n` sync frames from wire index `from`: each AU follows its submit. Returns the keyframes.
fn sync_frames(enc: &mut NvencCudaEncoder, frame: &mut CapturedFrame, from: u32, n: u32) -> u32 {
    let mut keys = 0;
    for i in from..from + n {
        frame.pts_ns = u64::from(i) * 8_333_333;
        enc.submit_indexed(frame, i).expect("sync submit");
        keys += u32::from(enc.poll().expect("poll").expect("AU").keyframe);
    }
    keys
}

/// 60 pipelined frames from wire index `from`, one in flight at a time. Returns the median
/// time the copy stream took to drain right after a submit, the median time to the AU, and
/// whether any AU was a keyframe. The driver queues work on the stream the IO streams are
/// bound to, so a copy stream that still has them drains later, and a blocking copy with it.
fn pipelined_frames(
    enc: &mut NvencCudaEncoder,
    frame: &mut CapturedFrame,
    from: u32,
) -> (std::time::Duration, std::time::Duration, bool) {
    use std::time::{Duration, Instant};
    let (mut drains, mut encodes, mut key) = (Vec::new(), Vec::new(), false);
    for i in from..from + 60 {
        frame.pts_ns = u64::from(i) * 8_333_333;
        enc.submit_indexed(frame, i).expect("pipelined submit");
        let t = Instant::now();
        cuda::copy_stream_sync().expect("the copy stream drains");
        drains.push(t.elapsed());
        let au = loop {
            if let Some(au) = enc.poll().expect("poll") {
                break au;
            }
            assert!(
                t.elapsed() < Duration::from_secs(2),
                "no AU for a pipelined frame"
            );
            std::thread::sleep(Duration::from_micros(50));
        };
        encodes.push(t.elapsed());
        key |= au.keyframe;
    }
    drains.sort();
    encodes.sort();
    (drains[30], encodes[30], key)
}

/// How long one sync frame takes while the copy stream is held for 200 ms by a wait queued
/// ahead of its copy. A session whose IO streams are the copy stream cannot finish the encode
/// before the wait is signalled. Any other session encodes the slot at once.
fn frame_time_behind_a_held_copy_stream(
    enc: &mut NvencCudaEncoder,
    frame: &mut CapturedFrame,
    i: u32,
) -> std::time::Duration {
    const HELD: std::time::Duration = std::time::Duration::from_millis(200);
    let mut importer = pf_zerocopy::Importer::new_for_capture(true).expect("in-process importer");
    let fd = importer.convert_timeline().expect("convert timeline fd");
    let sem = cuda::ExternalSemaphore::import_timeline_fd(fd).expect("import the timeline");
    sem.wait(1).expect("queue the wait");
    let signal = std::thread::spawn(move || {
        pf_zerocopy::cuda::make_current().expect("context on the signalling thread");
        std::thread::sleep(HELD);
        sem.signal_detached(1).expect("signal the wait");
    });
    let t = std::time::Instant::now();
    frame.pts_ns = u64::from(i) * 8_333_333;
    enc.submit_indexed(frame, i)
        .expect("submit behind the held stream");
    let au = enc.poll().expect("poll").expect("AU");
    let took = t.elapsed();
    signal.join().expect("signalling thread");
    assert!(!au.keyframe, "a keyframe behind the held stream");
    took
}

/// Hardware: both retrieve changes land on the open session, with no keyframe. Pipelined, its
/// copy stream drains as fast as that of a session rebuilt for it, so its IO streams left the
/// copy stream. Back on sync, an encode waits for the copy stream again, so they returned.
/// The third session keeps the streams bound while pipelined: its copy stream drains later,
/// which is the scale the other two are read against.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_retrieve_changes_on_the_open_session() {
    const W: u32 = 3840;
    const H: u32 = 2160;
    const WAITED: std::time::Duration = std::time::Duration::from_millis(150);
    set_env("PUNKTFUNK_ZEROCOPY_INPROC", "1");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if !Knobs::from_env().nvenc_stream_ordered
        || async_retrieve_requested()
        || async_retrieve_vetoed()
    {
        println!("skipped: the env pins the retrieve or the stream order");
        return;
    }
    let open = || {
        NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Nv12,
            W,
            H,
            120,
            40_000_000,
            true,
            8,
            false,
            ChromaFormat::Yuv420,
            false,
            4,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session")
    };
    // Real entropy: an encode of empty VRAM is over before the drain is measured.
    let mut frame = noise_nv12_frame(W, H, 0, 4);

    let mut enc = open();
    assert_eq!(
        sync_frames(&mut enc, &mut frame, 0, 3),
        1,
        "one opening IDR"
    );
    assert!(enc.stream_ordered(), "a sync session binds its IO streams");
    let bound = frame_time_behind_a_held_copy_stream(&mut enc, &mut frame, 3);
    assert!(
        bound >= WAITED,
        "the check itself: a bound encode took {bound:?}"
    );

    assert!(enc.set_pipelined(true), "escalation must be accepted");
    assert!(enc.live_switch, "the driver refused to move the IO streams");
    assert!(enc.s.retrieving() && !enc.stream_ordered());
    let (drain, encode, key) = pipelined_frames(&mut enc, &mut frame, 4);
    assert!(!key, "the escalation rebuilt the session");

    for _ in 0..1000 {
        if !enc.set_pipelined(false) {
            break;
        }
        while enc.poll().expect("poll").is_some() {}
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!enc.s.retrieving(), "the wind-back never landed");
    assert!(
        enc.live_switch && enc.stream_ordered(),
        "the wind-back did not bind the streams"
    );
    let back = frame_time_behind_a_held_copy_stream(&mut enc, &mut frame, 200);
    assert!(
        back >= WAITED,
        "the re-bound streams are not in force: {back:?}"
    );
    assert_eq!(
        sync_frames(&mut enc, &mut frame, 201, 5),
        0,
        "the wind-back rebuilt"
    );
    drop(enc);

    let mut rebuilt = open();
    sync_frames(&mut rebuilt, &mut frame, 0, 3);
    rebuilt.live_switch = false;
    assert!(rebuilt.set_pipelined(true), "escalation must be accepted");
    let (rebuilt_drain, rebuilt_encode, rebuilt_key) =
        pipelined_frames(&mut rebuilt, &mut frame, 3);
    assert!(rebuilt_key, "the control session did not rebuild");
    drop(rebuilt);

    let mut kept = open();
    sync_frames(&mut kept, &mut frame, 0, 3);
    assert!(kept.set_pipelined(true), "escalation must be accepted");
    // SAFETY: the session is open and drained; `teardown` frees the holder.
    unsafe { kept.bind_io_streams(kept.s.handle()) };
    let (kept_drain, kept_encode, _) = pipelined_frames(&mut kept, &mut frame, 3);
    drop(kept);

    println!(
        "nvenc retrieve change: bound frame {bound:?}, re-bound frame {back:?}; copy stream \
         drain / time to AU: live {drain:?} / {encode:?}, rebuilt {rebuilt_drain:?} / \
         {rebuilt_encode:?}, streams kept bound {kept_drain:?} / {kept_encode:?}"
    );
    assert!(
        kept_drain > rebuilt_drain * 10,
        "the check itself: bound streams cost the copy stream nothing"
    );
    assert!(
        drain * 10 < kept_drain,
        "the live session's IO streams are still on the copy stream"
    );
    remove_env("PUNKTFUNK_ZEROCOPY_INPROC");
}

/// Hardware: pipelined, the retrieve thread rings the loop's AU wake once per AU and rings
/// alone bring back every AU still in flight; a sync submit never rings.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_pipelined_retrieve_rings_the_au_wake() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    const W: u32 = 1920;
    const H: u32 = 1080;
    const FRAMES: u32 = 240;
    fn drain(enc: &mut NvencCudaEncoder) -> u32 {
        let mut aus = 0;
        while enc.poll().expect("poll").is_some() {
            aus += 1;
        }
        aus
    }
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    if async_retrieve_vetoed() {
        println!("skipped: PUNKTFUNK_NVENC_ASYNC=0 vetoes the escalation");
        return;
    }
    let period = Duration::from_secs(1) / 120;
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        120,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let (ring, rung) = mpsc::channel();
    enc.set_au_wake(Some(std::sync::Arc::new(move || {
        let _ = ring.send(());
    })));

    for i in 0..3u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("sync submit");
        assert_eq!(drain(&mut enc), 1, "sync: the AU follows its submit");
    }
    assert!(rung.try_recv().is_err(), "a sync submit rang the wake");

    assert!(enc.set_pipelined(true), "escalation must be accepted");
    let (mut aus, mut rings, mut by_ring) = (0u32, 0u32, 0u32);
    for i in 3..3 + FRAMES {
        let frame = nv12_frame(W, H, i);
        let tick = Instant::now();
        enc.submit_indexed(&frame, i).expect("pipelined submit");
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
            .expect("a ring for an AU still in flight");
        rings += 1;
        let got = drain(&mut enc);
        by_ring += got;
        aus += got;
    }
    // A poll can take the last AU before its ring lands.
    let deadline = Instant::now() + Duration::from_millis(500);
    while rings < FRAMES && Instant::now() < deadline {
        if rung.recv_timeout(Duration::from_millis(20)).is_ok() {
            rings += 1;
        }
    }
    println!("nvenc pipelined wake: {FRAMES} AUs, {rings} rings, {by_ring} AUs taken on a ring");
    assert!(enc.s.retrieving(), "retrieve thread must be live");
    assert_eq!(aus, FRAMES, "one AU per pipelined frame");
    assert_eq!(rings, FRAMES, "the retrieve thread rings once per AU");
}

/// Hardware: do slices become readable mid-encode? Prints a doNotWait timeline; asserts
/// only that 4 slices materialize. `--test-threads=1`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_subframe_slice_probe() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    let _guard = env_guard(&[
        ("PUNKTFUNK_NVENC_SLICES", "4"),
        ("PUNKTFUNK_NVENC_SUBFRAME", "1"),
    ]);

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let frame = nv12_frame(W, H, 0);
    enc.submit_indexed(&frame, 0).expect("submit opening frame");
    enc.poll().expect("poll").expect("opening AU");

    // Spin doNotWait against the in-flight bitstream before the blocking poll.
    let frame = nv12_frame(W, H, 1);
    enc.submit_indexed(&frame, 1).expect("submit probed frame");
    let bs = enc.s.pending().back().expect("in-flight entry").bs;
    let mut offsets = vec![0u32; slice_offsets_len(W, H)];
    let t0 = std::time::Instant::now();
    let mut timeline: Vec<(u64, nv::NVENCSTATUS, u32, u32)> = Vec::new();
    loop {
        // SAFETY: live session; `bs` is the just-submitted bitstream. `offsets` is sized for
        // this frame. The guard unlocks before the next iteration.
        let lock =
            unsafe { BitstreamLock::new(api(), enc.s.handle(), bs, true, Some(&mut offsets)) };
        let (status, n, bytes) = match lock {
            Ok(l) => (
                nv::NVENCSTATUS::NV_ENC_SUCCESS,
                l.info().numSlices,
                l.info().bitstreamSizeInBytes,
            ),
            Err(st) => (st, 0, 0),
        };
        let t_us = t0.elapsed().as_micros() as u64;
        timeline.push((t_us, status, n, bytes));
        // Complete = 4 slices. LOCK_BUSY = still encoding. 50 ms safety window.
        if (status == nv::NVENCSTATUS::NV_ENC_SUCCESS && n >= 4) || t_us > 50_000 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(50));
    }
    println!("subframe probe timeline (t_us, status, numSlices, bytes):");
    for (t, st, n, b) in &timeline {
        println!("  {t:>7} us  {st:?}  slices={n}  bytes={b}");
    }
    // The driver hands a complete AU out once from R620 on: to the sample that saw it whole,
    // and the poll after it finds none left. An older driver repeats it.
    let au = enc.poll().expect("poll probed frame").expect("probed AU");
    let last = timeline.last().expect("at least one sample");
    assert!(last.3 > 0, "the complete sample must carry data");
    assert!(
        au.data.is_empty() || au.data.len() == last.3 as usize,
        "the poll repeats the whole AU or nothing: {} of {} bytes",
        au.data.len(),
        last.3
    );
    assert_eq!(
        last.2, 4,
        "4 slices must materialize (PUNKTFUNK_NVENC_SLICES=4 + subframe readback armed)"
    );
    // One more frame — session still healthy.
    let frame = nv12_frame(W, H, 2);
    enc.submit_indexed(&frame, 2).expect("submit follow-up");
    let au = enc.poll().expect("poll").expect("follow-up AU");
    assert!(!au.data.is_empty(), "the follow-up AU must carry data");
}

/// Hardware: how many slices NVENC cuts for each ask, per picture kind, and what the poll costs.
/// Each row is one session of 12 frames, a wave from frame 6 on where the GPU has one. A run of
/// equal pictures prints once: `I8 P8x5 W9x6`, then the median and worst poll of the P pictures.
/// `--test-threads=1`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on an NVIDIA box"]
fn nvenc_cuda_slice_count_table() {
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    const MODES: [(u32, u32, u32); 5] = [
        (1280, 720, 60),
        (1920, 1080, 60),
        (2560, 1440, 60),
        (3840, 2160, 60),
        (3840, 2160, 120),
    ];
    println!("codec mode asked sub-frame split | slices per picture | poll p50/max us | chunks");
    for (w, h, fps) in MODES {
        let frames: Vec<_> = (0..2).map(|i| noise_nv12_frame(w, h, i, 8)).collect();
        for codec in [Codec::H264, Codec::H265] {
            for subframe in ["0", "1"] {
                let _guard = env_guard(&[("PUNKTFUNK_NVENC_SUBFRAME", subframe)]);
                for asked in [4, 8, 16, 32] {
                    slice_count_row(codec, (w, h, fps), asked, &frames);
                }
            }
        }
    }
}

fn slice_count_row(
    codec: Codec,
    (w, h, fps): (u32, u32, u32),
    asked: u32,
    frames: &[CapturedFrame],
) {
    let mut enc = NvencCudaEncoder::open(
        codec,
        PixelFormat::Nv12,
        w,
        h,
        fps,
        50_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        asked,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let mut runs: Vec<(char, u32, u32)> = Vec::new();
    let (mut waits, mut chunks) = (Vec::new(), Vec::new());
    for i in 0..12u32 {
        if i == 6 {
            enc.s.distrust();
            enc.s.invalidate_ref_frames(5, 5);
        }
        let waving = enc.s.wave.is_some();
        enc.submit_indexed(&frames[i as usize % frames.len()], i)
            .expect("submit");
        let t0 = std::time::Instant::now();
        let (mut au, mut cuts, mut keyframe) = (Vec::new(), 0, false);
        loop {
            let c = enc.poll_chunk().expect("poll_chunk").expect("in flight");
            au.extend_from_slice(&c.data);
            cuts += 1;
            if c.last {
                keyframe |= c.keyframe;
                break;
            }
        }
        let kind = match (keyframe, waving) {
            (true, _) => 'I',
            (_, true) => 'W',
            _ => 'P',
        };
        if kind == 'P' {
            waits.push(t0.elapsed().as_micros() as u64);
            chunks.push(cuts);
        }
        let slices = crate::parameter_sets::slice_count(codec, &au);
        match runs.last_mut() {
            Some((k, n, count)) if (*k, *n) == (kind, slices) => *count += 1,
            _ => runs.push((kind, slices, 1)),
        }
    }
    waits.sort_unstable();
    let runs: Vec<_> = runs.iter().map(|(k, n, c)| format!("{k}{n}x{c}")).collect();
    println!(
        "{codec:?} {w}x{h}@{fps} asked={asked} sub={} split={} | {} | {}/{} | {chunks:?}",
        enc.supports_chunked_poll(),
        enc.s.split_mode,
        runs.join(" "),
        waits[waits.len() / 2],
        waits[waits.len() - 1],
    );
}

/// Annex-B NAL start code.
fn starts_with_start_code(d: &[u8]) -> bool {
    d.starts_with(&[0, 0, 0, 1]) || d.starts_with(&[0, 0, 1])
}

/// Hardware: chunked poll at defaults (4 slices + sub-frame). First/last metadata, Annex-B
/// cuts, shadow reassembly. At least one multi-chunk frame. `--test-threads=1`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_chunked_poll_end_to_end() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    // Defaults under test — no leaked knobs.
    remove_env("PUNKTFUNK_NVENC_SLICES");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");

    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        4,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");

    let mut multi_chunk_frames = 0usize;
    let mut total_chunks = 0usize;
    for i in 0..6u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("submit");
        assert!(
            enc.supports_chunked_poll(),
            "4 slices + subframe on a sync session must arm chunked poll"
        );
        let mut au = Vec::new();
        let mut chunks = 0usize;
        loop {
            let c = enc
                .poll_chunk()
                .expect("poll_chunk")
                .expect("an AU is in flight — poll_chunk must block, never None");
            if chunks == 0 {
                assert!(c.first, "the first chunk must open the AU");
                assert_eq!(
                    c.keyframe,
                    i == 0,
                    "only the session-opening frame is an IDR"
                );
            }
            assert_eq!(c.pts_ns, i as u64 * 16_666_667, "pts rides every chunk");
            assert!(!c.recovery_anchor, "no RFI happened");
            if !c.data.is_empty() {
                assert!(
                    starts_with_start_code(&c.data),
                    "chunk cut must land on an Annex-B start code (frame {i}, chunk {chunks})"
                );
            }
            au.extend_from_slice(&c.data);
            chunks += 1;
            if c.last {
                break;
            }
        }
        assert!(!au.is_empty(), "frame {i} produced an empty AU");
        assert!(
            enc.s.chunk.is_none(),
            "chunk state must be cleared once the AU closes"
        );
        if chunks > 1 {
            multi_chunk_frames += 1;
        }
        total_chunks += chunks;
        println!("frame {i}: {chunks} chunks, {} bytes", au.len());
    }
    assert!(
        multi_chunk_frames >= 1,
        "sub-frame readback yielded no multi-chunk frame — incremental slice readback \
         regressed (the probe shows ~200 µs slice spacing on this GPU)"
    );
    println!(
        "nvenc_cuda chunked poll: {total_chunks} chunks over 6 frames, \
         {multi_chunk_frames} frames chunked"
    );

    // A drained chunked AU leaves `poll()` usable.
    let frame = nv12_frame(W, H, 6);
    enc.submit_indexed(&frame, 6)
        .expect("submit plain-poll frame");
    let au = enc.poll().expect("poll").expect("AU");
    assert!(!au.data.is_empty());
}

/// Hardware: client `slices=1` must encode single-slice with chunked poll disarmed.
/// No env knobs. `--test-threads=1`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_single_slice_client_ceiling() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    // Negotiated ceiling, not the operator override.
    remove_env("PUNKTFUNK_NVENC_SLICES");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        true,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        1, // client never advertised multi-slice
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    for i in 0..4u32 {
        let frame = nv12_frame(W, H, i);
        enc.submit_indexed(&frame, i).expect("submit");
        assert_eq!(
            enc.s.slices, 1,
            "a 1-slice client ceiling must clamp the Phase-3 default"
        );
        assert!(
            !enc.supports_chunked_poll(),
            "single-slice sessions have no boundaries — chunked poll must stay disarmed"
        );
        let au = enc.poll().expect("poll").expect("one AU per sync frame");
        assert!(!au.data.is_empty(), "frame {i} produced an empty AU");
    }
}

/// Hardware: `PUNKTFUNK_NVENC_SLICES=1` disarms chunked poll; `poll_chunk` is one
/// self-closing whole-AU chunk. `--test-threads=1`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on the RTX box (.21)"]
fn nvenc_cuda_chunked_poll_fallback_whole_au() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let _guard = EnvGuard(vec!["PUNKTFUNK_NVENC_SLICES", "PUNKTFUNK_NVENC_SUBFRAME"]);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");

    // Explicit single slice — no boundaries.
    set_env("PUNKTFUNK_NVENC_SLICES", "1");
    remove_env("PUNKTFUNK_NVENC_SUBFRAME");
    let mut enc = open_h265();
    let frame = nv12_frame(W, H, 0);
    enc.submit_indexed(&frame, 0).expect("submit");
    assert!(
        !enc.supports_chunked_poll(),
        "PUNKTFUNK_NVENC_SLICES=1 → chunked poll must not arm"
    );
    let c = enc
        .poll_chunk()
        .expect("poll_chunk")
        .expect("whole-AU chunk");
    assert!(c.first && c.last, "fallback chunk must be self-closing");
    assert!(c.keyframe, "opening AU is the session IDR");
    assert!(!c.data.is_empty());
    assert!(
        enc.poll_chunk().expect("poll_chunk").is_none(),
        "nothing in flight → None"
    );
    drop(enc);

    // Sub-frame vetoed: slices stay, chunked poll disarms, plain `poll` carries.
    remove_env("PUNKTFUNK_NVENC_SLICES");
    set_env("PUNKTFUNK_NVENC_SUBFRAME", "0");
    let mut enc = open_h265();
    let frame = nv12_frame(W, H, 0);
    enc.submit_indexed(&frame, 0).expect("submit");
    assert!(
        !enc.supports_chunked_poll(),
        "PUNKTFUNK_NVENC_SUBFRAME=0 → chunked poll must not arm"
    );
    let au = enc.poll().expect("poll").expect("AU");
    assert!(au.keyframe && !au.data.is_empty());
}

/// Encode `frames` of one LINEAR buffer through the in-place lane and return the stream.
/// Asserts the lane took them: a mapped buffer, never the worker.
fn encode_in_place<B>(
    dmabuf: &B,
    frame: impl Fn(u32) -> CapturedFrame,
    depth: u8,
    hdr: bool,
    chroma: ChromaFormat,
    frames: u32,
) -> (NvencCudaEncoder, Vec<u8>) {
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let first = frame(0);
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        first.format,
        first.width,
        first.height,
        60,
        80_000_000,
        false,
        depth,
        hdr,
        chroma,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let mut stream = Vec::new();
    for i in 0..frames {
        enc.submit_indexed(&frame(i), i).expect("submit in place");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
    }
    let _ = dmabuf;
    assert!(
        enc.lane.in_place != InPlace::Closed,
        "the in-place lane latched off"
    );
    assert!(
        enc.direct.as_ref().is_some_and(|d| !d.bufs.is_empty()),
        "no buffer was encoded in place"
    );
    assert!(enc.worker.is_none(), "a frame went through the worker");
    (enc, stream)
}

fn close(got: u32, want: u32, tol: u32, what: &str) {
    assert!(
        got.abs_diff(want) <= tol,
        "{what}: got {got}, want {want} ±{tol}"
    );
}

/// The split NV12 picture in tight rows: luma 40 left and 200 right, then `pad` rows of 255,
/// then chroma U 100, V 160 left and the reverse right.
fn split_nv12((w, h): (u32, u32), pad: u32) -> Vec<u8> {
    let left = |x: u32| x < w / 2;
    let mut bytes = Vec::new();
    for _ in 0..h {
        bytes.extend((0..w).map(|x| if left(x) { 40u8 } else { 200 }));
    }
    bytes.extend(std::iter::repeat_n(255u8, (w * pad) as usize));
    for _ in 0..h / 2 {
        bytes.extend((0..w).map(|x| match (left(x), x % 2) {
            (true, 0) => 100u8,
            (true, _) => 160,
            (false, 0) => 160,
            (false, _) => 100,
        }));
    }
    bytes
}

/// `stream` decodes to [`split_nv12`]: both lumas, and chroma in the first and the last row.
fn assert_split_nv12(stream: &[u8], (w, h): (u32, u32), case: &str) {
    let out = decode_first(stream, "in-place-nv12.h265", "nv12");
    let (y, uv) = out.split_at((w * h) as usize);
    let at = |x: u32, row: u32| (row * w + x) as usize;
    let what = |s: &str| format!("{case}: {s}");
    close(u32::from(y[at(w / 4, h / 2)]), 40, 3, &what("left luma"));
    close(
        u32::from(y[at(3 * w / 4, h - 1)]),
        200,
        3,
        &what("right luma, last row"),
    );
    close(
        u32::from(uv[at((w / 4) & !1, 0)]),
        100,
        3,
        &what("left U, first row"),
    );
    close(
        u32::from(uv[at(((w / 4) & !1) + 1, h / 4)]),
        160,
        3,
        &what("left V"),
    );
    close(
        u32::from(uv[at((3 * w / 4) & !1, h / 2 - 1)]),
        160,
        3,
        &what("right U, last row"),
    );
}

/// Hardware: a producer NV12 encodes in place, chroma read from right below the luma or below
/// padding rows (the producer's `plane1`). Padding holds 255, so a misread chroma shows.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg"]
fn nvenc_cuda_in_place_nv12() {
    const W: u32 = 1280;
    const H: u32 = 720;
    for pad in [0u32, 16] {
        let buf = LinearDmabuf::new(&split_nv12((W, H), pad));
        let frame = |i| {
            let mut f = buf.frame(PixelFormat::Nv12, b"NV12", W, H, W, i);
            if let FramePayload::Dmabuf(d) = &mut f.payload {
                d.plane1 = Some((W * (H + pad), W));
            }
            f
        };
        let (enc, stream) = encode_in_place(&buf, frame, 8, false, ChromaFormat::Yuv420, 3);
        assert_eq!(
            enc.s.buffer_fmt,
            nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12
        );
        assert_split_nv12(&stream, (W, H), &format!("pad {pad}"));
    }
}

/// Hardware: the driver's own LINEAR two-plane image, sent as one block with no chroma plane
/// named, encodes in place with its chroma read from where the driver put that plane. At
/// 1920×1080 the driver pads the luma plane by a part of a row, so chroma read from right
/// below the luma is wrong.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg"]
fn nvenc_cuda_in_place_one_block_image() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    let node = pf_zerocopy::egl::nvidia_render_node();
    let image = crate::planar_probe::paint(&node, 0, false, (W, H), &split_nv12((W, H), 0))
        .expect("a LINEAR NV12 image on the NVIDIA device");
    let [luma, chroma] = image.planes;
    assert_ne!(
        chroma.0,
        luma.0 + luma.1 * H,
        "the driver put the chroma right below the luma: this size proves nothing"
    );
    let frame = |i: u32| CapturedFrame {
        provenance: Default::default(),
        width: W,
        height: H,
        pts_ns: u64::from(i) * 16_666_667,
        format: PixelFormat::Nv12,
        payload: FramePayload::Dmabuf(pf_frame::DmabufFrame {
            fd: image.fd.try_clone().expect("dup"),
            fourcc: u32::from_le_bytes(*b"NV12"),
            modifier: 0,
            plane1: None,
            offset: luma.0,
            stride: luma.1,
            hold: Some(std::sync::Arc::new(())),
            health: pf_zerocopy::zero_copy_health(0x5003),
            rebuild: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        cursor: None,
    };
    let (_enc, stream) = encode_in_place(&image, frame, 8, false, ChromaFormat::Yuv420, 3);
    assert_split_nv12(&stream, (W, H), "one block");
}

/// Hardware: a producer P010 (HDR, or gamescope's 10-bit SDR) encodes in place as Main10.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit encode, and ffmpeg"]
fn nvenc_cuda_in_place_p010() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let sample = |v: u16| (v << 6).to_le_bytes();
    let mut bytes = Vec::new();
    for _ in 0..H {
        bytes.extend((0..W).flat_map(|x| sample(if x < W / 2 { 160 } else { 800 })));
    }
    for _ in 0..H / 2 {
        bytes.extend((0..W).flat_map(|x| sample(if x % 2 == 0 { 400 } else { 640 })));
    }
    let buf = LinearDmabuf::new(&bytes);
    for hdr in [true, false] {
        let (enc, stream) = encode_in_place(
            &buf,
            |i| {
                let mut f = buf.frame(PixelFormat::P010, b"P010", W, H, W * 2, i);
                if let FramePayload::Dmabuf(d) = &mut f.payload {
                    d.plane1 = Some((W * 2 * H, W * 2));
                }
                f
            },
            10,
            hdr,
            ChromaFormat::Yuv420,
            3,
        );
        assert_eq!(
            enc.s.buffer_fmt,
            nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        );
        assert_eq!((enc.s.bit_depth, enc.s.hdr), (10, hdr));
        let out = decode_first(&stream, "in-place-p010.h265", "p010le");
        let px = |i: usize| u32::from(u16::from_le_bytes([out[2 * i], out[2 * i + 1]]) >> 6);
        let luma = (W * H) as usize;
        close(px((H / 2 * W + W / 4) as usize), 160, 4, "left luma");
        close(px((H / 2 * W + 3 * W / 4) as usize), 800, 4, "right luma");
        close(px(luma + (H / 4 * W + 200) as usize), 400, 4, "U");
        close(px(luma + (H / 4 * W + 201) as usize), 640, 4, "V");
    }
}

/// One-pixel red and blue columns in BGRx: they survive only at full chroma, where 4:2:0 would
/// blur both to purple.
fn red_blue_columns(w: u32, h: u32) -> Vec<u8> {
    (0..h)
        .flat_map(|_| {
            (0..w).flat_map(|x| {
                if x % 2 == 0 {
                    [0u8, 0, 255, 255]
                } else {
                    [255, 0, 0, 255]
                }
            })
        })
        .collect()
}

/// The middle row of [`red_blue_columns`] still holds its red and blue columns.
fn assert_red_blue_columns(stream: &[u8], name: &str, w: u32, h: u32) {
    let rgb = decode_first(stream, name, "rgb24");
    let at = |x: u32| ((h / 2 * w + x) * 3) as usize;
    let (red, blue) = (&rgb[at(100)..at(100) + 3], &rgb[at(101)..at(101) + 3]);
    assert!(
        red[0] > 200 && red[2] < 60,
        "{name}: even column is not red: {red:?}"
    );
    assert!(
        blue[2] > 200 && blue[0] < 60,
        "{name}: odd column is not blue: {blue:?}"
    );
}

/// Hardware: the first visible pointer of an in-place session. The stream runs on in place while
/// the convert worker starts beside it, and once it is up the pointer goes through it. Needs
/// `punktfunk-encode-worker` beside the test binary or on `PATH`.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and punktfunk-encode-worker"]
fn nvenc_cuda_first_pointer_does_not_hold_the_stream() {
    const W: u32 = 1280;
    const H: u32 = 720;
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let buf = LinearDmabuf::new(&vec![128u8; (W * H * 4) as usize]);
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Bgrx,
        W,
        H,
        60,
        20_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        true,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let encode = |enc: &mut NvencCudaEncoder, i: u32, pointer: bool| {
        let mut frame = buf.frame(PixelFormat::Bgrx, b"XR24", W, H, W * 4, i);
        frame.cursor = pointer.then(|| pf_frame::CursorOverlay {
            x: 64,
            y: 40,
            w: 32,
            h: 32,
            rgba: std::sync::Arc::new(vec![0xFF; 32 * 32 * 4]),
            serial: 1,
            hot_x: 0,
            hot_y: 0,
            visible: true,
        });
        let t0 = std::time::Instant::now();
        enc.submit_indexed(&frame, i).expect("submit");
        enc.poll().expect("poll").expect("an access unit");
        t0.elapsed()
    };
    for i in 0..5 {
        encode(&mut enc, i, false);
    }
    assert!(enc.direct.is_some() && enc.worker.is_none(), "in place");
    let (mut worst, mut i) = (std::time::Duration::ZERO, 5);
    while enc.last_raw.is_none() {
        assert!(i < 600, "no pointer frame reached the worker");
        worst = worst.max(encode(&mut enc, i, true));
        std::thread::sleep(std::time::Duration::from_millis(16));
        i += 1;
    }
    println!("first pointer: {} frames in place, worst {worst:?}", i - 5);
    assert!(worst.as_millis() < 50, "a frame took {worst:?}");
}

/// Hardware: packed 8-bit RGB encodes in place as 4:4:4, in an 8-bit session and in a 10-bit
/// SDR one, where NVENC widens it.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit HEVC 4:4:4, and ffmpeg"]
fn nvenc_cuda_in_place_444_rgb() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let buf = LinearDmabuf::new(&red_blue_columns(W, H));
    for depth in [8u8, 10] {
        let (enc, stream) = encode_in_place(
            &buf,
            |i| buf.frame(PixelFormat::Bgrx, b"XR24", W, H, W * 4, i),
            depth,
            false,
            ChromaFormat::Yuv444,
            3,
        );
        assert_eq!(
            enc.s.buffer_fmt,
            nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_ARGB
        );
        assert_eq!((enc.s.bit_depth, enc.s.hdr), (depth, false));
        assert!(enc.caps().chroma_444, "the session must encode 4:4:4");
        assert_red_blue_columns(&stream, "in-place-444.h265", W, H);
    }
}

/// Hardware: packed 10-bit encodes in place, at 4:2:0 and 4:4:4, as HDR (gamescope's HDR
/// fallback) and as SDR (gamescope's own 10-bit SDR). The decode reads the stream's colour, so
/// the RGB comes back only when NVENC converts with the matrix the stream names.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit HEVC 4:4:4, and ffmpeg"]
fn nvenc_cuda_in_place_packed_10bit() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let px = |r: u32, g: u32, b: u32| (b | g << 10 | r << 20).to_le_bytes();
    let bytes: Vec<u8> = (0..H)
        .flat_map(|_| {
            (0..W).flat_map(move |x| {
                if x < W / 2 {
                    px(800, 200, 100)
                } else {
                    px(100, 500, 900)
                }
            })
        })
        .collect();
    let buf = LinearDmabuf::new(&bytes);
    for hdr in [true, false] {
        for chroma in [ChromaFormat::Yuv420, ChromaFormat::Yuv444] {
            let (enc, stream) = encode_in_place(
                &buf,
                |i| buf.frame(PixelFormat::X2Rgb10, b"XR30", W, H, W * 4, i),
                10,
                hdr,
                chroma,
                3,
            );
            assert_eq!(
                enc.s.buffer_fmt,
                nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_ARGB10
            );
            assert_eq!((enc.s.bit_depth, enc.s.hdr), (10, hdr));
            assert_eq!(enc.caps().chroma_444, chroma.is_444());
            let rgb = decode_first(&stream, "in-place-rgb10.h265", "rgb48le");
            let ch = |x: u32, c: u32| {
                let i = (((H / 2 * W + x) * 3 + c) * 2) as usize;
                u32::from(u16::from_le_bytes([rgb[i], rgb[i + 1]]) >> 6)
            };
            for (x, want) in [(W / 4, [800, 200, 100]), (3 * W / 4, [100, 500, 900])] {
                for (c, &want) in want.iter().enumerate() {
                    close(
                        ch(x, c as u32),
                        want,
                        24,
                        &format!("hdr={hdr} {chroma:?} x={x} channel {c}"),
                    );
                }
            }
        }
    }
}

/// Hardware: a repeat of a buffer whose encodes are still in flight takes a registration of
/// its own. NVENC hands a doubly mapped registration one mapping, which the first retire
/// would unmap under the second.
#[test]
#[ignore = "requires an NVIDIA GPU + driver"]
fn nvenc_cuda_in_place_repeats_in_flight() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let buf = LinearDmabuf::new(&vec![128u8; (W * H * 3 / 2) as usize]);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Nv12,
        W,
        H,
        60,
        20_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    assert!(enc.set_pipelined(true), "pipelined retrieve refused");
    let (mut aus, n) = (0, 24u32);
    for i in 0..n {
        enc.submit_indexed(&buf.frame(PixelFormat::Nv12, b"NV12", W, H, W, i), i)
            .expect("submit");
        while let Some(_au) = enc.poll().expect("poll") {
            aus += 1;
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while aus < n {
        assert!(
            std::time::Instant::now() < deadline,
            "only {aus} of {n} AUs came back"
        );
        match enc.poll().expect("drain") {
            Some(_) => aus += 1,
            None => std::thread::sleep(std::time::Duration::from_millis(2)),
        }
    }
    let regs = enc
        .direct
        .as_ref()
        .map_or(0, |d| d.bufs.values().map(|b| b.regs.len()).sum());
    assert!(
        regs > 1,
        "repeats in flight shared one registration ({regs})"
    );
    println!("in-place repeats: {aus} AUs over {regs} registrations of one buffer");
}

/// Hardware: a packed-RGB row off any driver's pitch alignment encodes in place unsheared.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg"]
fn nvenc_cuda_in_place_unaligned_pitch() {
    let buf = LinearDmabuf::new(&edge_frame(ODD_W, ODD_H, ODD_W * 4));
    let frame = |i| buf.frame(PixelFormat::Bgrx, b"XR24", ODD_W, ODD_H, ODD_W * 4, i);
    let (_enc, stream) = encode_in_place(&buf, frame, 8, false, ChromaFormat::Yuv420, 3);
    assert_edge_is_straight(&stream, "in-place-unaligned.h265", ODD_W, ODD_H);
}

/// Hardware: the same row through the worker's convert, the lane a frame takes once the host
/// draws the cursor. NVIDIA reads a LINEAR image at a pitch rounded up to 32 bytes; the convert
/// reads the buffer's bytes instead. Run alone: it sets process env.
#[test]
#[ignore = "requires an NVIDIA GPU + driver and ffmpeg"]
fn nvenc_cuda_convert_lane_unaligned_pitch() {
    // In-process, so the convert under test is this build's and not an installed worker's.
    let env = env_guard(&[
        ("PUNKTFUNK_ZEROCOPY_INPROC", "1"),
        ("PUNKTFUNK_NVENC_DIRECT", "0"),
    ]);
    let bytes = edge_frame(ODD_W, ODD_H, ODD_W * 4);
    let buf = LinearDmabuf::new(&bytes);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Bgrx,
        ODD_W,
        ODD_H,
        60,
        80_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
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
    drop(env);
    assert!(enc.direct.is_none(), "a frame was encoded in place");
    assert!(enc.worker.is_some(), "no frame went through the worker");
    assert_edge_is_straight(&stream, "convert-lane-unaligned.h265", ODD_W, ODD_H);
}

/// Hardware: a raw frame the worker refuses costs that frame alone. The session stays open, the
/// last picture goes out again with no IDR, and the next frame converts. Run alone: it sets
/// process env.
#[test]
#[ignore = "requires an NVIDIA GPU + driver"]
fn nvenc_cuda_a_refused_frame_keeps_the_session() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let env = env_guard(&[
        ("PUNKTFUNK_ZEROCOPY_INPROC", "1"),
        ("PUNKTFUNK_NVENC_DIRECT", "0"),
    ]);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let buf = LinearDmabuf::new(&red_blue_columns(W, H));
    let mut enc = NvencCudaEncoder::open(
        Codec::H265,
        PixelFormat::Bgrx,
        W,
        H,
        60,
        20_000_000,
        false,
        8,
        false,
        ChromaFormat::Yuv420,
        false,
        1,
        true,
        &Knobs::from_env(),
    )
    .expect("open NVENC CUDA session");
    let mut session = None;
    for i in 0..6u32 {
        let mut frame = buf.frame(PixelFormat::Bgrx, b"XR24", W, H, W * 4, i);
        if let (3, FramePayload::Dmabuf(d)) = (i, &mut frame.payload) {
            // A plain file is no dma-buf: the import refuses it.
            d.fd = std::fs::File::open("/proc/self/exe")
                .expect("a file")
                .into();
        }
        enc.submit_indexed(&frame, i).expect("submit");
        let au = enc.poll().expect("poll").expect("an access unit");
        assert_eq!(au.keyframe, i == 0, "AU {i}");
        let open = *session.get_or_insert(enc.s.handle());
        assert_eq!(enc.s.handle(), open, "frame {i} rebuilt the session");
        let last = enc.last_raw.expect("a slot holds the last picture");
        assert_eq!(last.pts_ns != frame.pts_ns, i == 3, "frame {i}");
    }
    drop(env);
}

/// Hardware: 8-bit RGB through the worker's convert at 4:4:4, the lane gamescope's 8-bit
/// fallback takes. An 8-bit session converts it to planar YUV444; a 10-bit SDR session keeps it
/// packed so NVENC widens it and the stream stays at the depth the client was told. Run alone:
/// it sets process env.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit HEVC 4:4:4, and ffmpeg"]
fn nvenc_cuda_convert_lane_444_keeps_the_session_depth() {
    use nv::NV_ENC_BUFFER_FORMAT as F;
    const W: u32 = 1280;
    const H: u32 = 720;
    let env = env_guard(&[
        ("PUNKTFUNK_ZEROCOPY_INPROC", "1"),
        ("PUNKTFUNK_NVENC_DIRECT", "0"),
    ]);
    let buf = LinearDmabuf::new(&red_blue_columns(W, H));
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut results = Vec::new();
    for (depth, slot) in [
        (8u8, F::NV_ENC_BUFFER_FORMAT_YUV444),
        (10, F::NV_ENC_BUFFER_FORMAT_ARGB),
    ] {
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::Bgrx,
            W,
            H,
            60,
            80_000_000,
            false,
            depth,
            false,
            ChromaFormat::Yuv444,
            false,
            1,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");
        let mut stream = Vec::new();
        for i in 0..3 {
            let frame = buf.frame(PixelFormat::Bgrx, b"XR24", W, H, W * 4, i);
            enc.submit_indexed(&frame, i).expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                stream.extend_from_slice(&au.data);
            }
        }
        enc.flush().expect("flush");
        while let Some(au) = enc.poll().expect("poll") {
            stream.extend_from_slice(&au.data);
        }
        results.push((depth, slot, enc, stream));
    }
    drop(env);
    for (depth, slot, enc, stream) in results {
        assert!(
            enc.direct.is_none(),
            "{depth}-bit: a frame was encoded in place"
        );
        assert!(
            enc.worker.is_some(),
            "{depth}-bit: no frame went through the worker"
        );
        assert_eq!(enc.s.buffer_fmt, slot, "{depth}-bit slot");
        assert_eq!((enc.s.bit_depth, enc.s.hdr), (depth, false));
        assert!(
            enc.caps().chroma_444,
            "{depth}-bit: the session must encode 4:4:4"
        );
        assert_red_blue_columns(&stream, &format!("convert-lane-444-{depth}.h265"), W, H);
    }
}

/// Hardware: packed 10-bit RGB through the worker reaches NVENC as P010, HDR and SDR. A red line
/// on an odd column is a quarter of the light of the chroma sample on each side of it, so both
/// come back the same. A converter that averages a column pair leaves the right one neutral. Run
/// alone: it sets process env.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit encode, and ffmpeg"]
fn nvenc_cuda_convert_lane_ten_bit_chroma_is_left_sited() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let env = env_guard(&[
        ("PUNKTFUNK_ZEROCOPY_INPROC", "1"),
        ("PUNKTFUNK_NVENC_DIRECT", "0"),
    ]);
    let bytes: Vec<u8> = (0..W * H)
        .flat_map(|i| (if i % 4 == 1 { 769u32 << 20 } else { 0 }).to_le_bytes())
        .collect();
    let buf = LinearDmabuf::new(&bytes);
    pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
    let mut results = Vec::new();
    for hdr in [true, false] {
        let mut enc = NvencCudaEncoder::open(
            Codec::H265,
            PixelFormat::X2Rgb10,
            W,
            H,
            60,
            80_000_000,
            false,
            10,
            hdr,
            ChromaFormat::Yuv420,
            false,
            1,
            true,
            &Knobs::from_env(),
        )
        .expect("open NVENC CUDA session");
        let mut stream = Vec::new();
        for i in 0..3 {
            let frame = buf.frame(PixelFormat::X2Rgb10, b"XR30", W, H, W * 4, i);
            enc.submit_indexed(&frame, i).expect("submit");
            while let Some(au) = enc.poll().expect("poll") {
                stream.extend_from_slice(&au.data);
            }
        }
        results.push((hdr, enc, stream));
    }
    drop(env);
    for (hdr, enc, stream) in results {
        assert!(enc.worker.is_some(), "no frame went through the worker");
        assert_eq!(
            enc.s.buffer_fmt,
            nv::NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        );
        assert_eq!((enc.s.bit_depth, enc.s.hdr), (10, hdr));
        let out = decode_first(&stream, "convert-lane-10bit.h265", "p010le");
        // Cr of the chroma samples at columns 400 and 402, either side of the line at 401.
        let cr = |x: u32| {
            let i = 2 * (W * H + H / 4 * W + x + 1) as usize;
            u32::from(u16::from_le_bytes([out[i], out[i + 1]]) >> 6)
        };
        assert!(
            cr(400) > 600,
            "hdr={hdr}: the line has no colour: {}",
            cr(400)
        );
        close(
            cr(402),
            cr(400),
            16,
            &format!("hdr={hdr}: right of the line"),
        );
    }
}

/// Ten switches between 8-bit SDR and 10-bit HDR at a headset's size, the way a VR session makes
/// them: through [`crate::open_video`], with `punktfunk-encode-worker` beside the test binary or
/// on `PATH`. It prints each switch's steps beside the encoder's and the worker's own log lines,
/// then what an encoder opened anew costs. The first AU of each is there within 200 ms.
fn range_switches(codec: Codec, bitrate_bps: u64) {
    const W: u32 = 4000;
    const H: u32 = 2040;
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter("info")
        .try_init();
    let _env = env_guard(&[("PUNKTFUNK_NVENC_DIRECT", "0")]);
    let buf = LinearDmabuf::new(&vec![0x80; (W * H * 4) as usize]);
    let resolved = crate::resolve();
    let params = |hdr| OpenParams {
        codec,
        format: format_of(hdr).0,
        width: W,
        height: H,
        fps: 90,
        bitrate_bps,
        cuda: false,
        bit_depth: if hdr { 10 } else { 8 },
        hdr,
        chroma: ChromaFormat::Yuv420,
        cursor_blend: false,
        slices: 1,
        single_reference: false,
        full_range: true,
        min_qp: Default::default(),
    };
    fn format_of(hdr: bool) -> (PixelFormat, &'static [u8; 4]) {
        match hdr {
            true => (PixelFormat::X2Bgr10, b"XB30"),
            false => (PixelFormat::Rgbx, b"XB24"),
        }
    }
    let mut n = 0;
    // The first AU's time, then three frames more, as a stream that runs.
    let mut stream = |enc: &mut dyn Encoder, hdr| {
        let t0 = std::time::Instant::now();
        let (format, fourcc) = format_of(hdr);
        let mut steps = Vec::new();
        for i in 0..4 {
            let frame = buf.frame(format, fourcc, W, H, W * 4, n);
            enc.submit_indexed(&frame, n).expect("submit");
            n += 1;
            steps.push(t0.elapsed().as_secs_f64() * 1e3);
            let au = loop {
                if let Some(au) = enc.poll().expect("poll") {
                    break au;
                }
                assert!(t0.elapsed().as_secs() < 10, "no AU");
                std::thread::sleep(std::time::Duration::from_micros(200));
            };
            assert_eq!(au.keyframe, i == 0 || codec == Codec::PyroWave, "AU {i}");
            steps.push(t0.elapsed().as_secs_f64() * 1e3);
        }
        (steps[0], steps[1])
    };
    let mut enc = crate::open_video(&resolved, params(false)).expect("open");
    enc.set_input_ring_depth(1);
    stream(&mut *enc, false);
    let mut totals = Vec::new();
    for i in 0..10 {
        let hdr = i % 2 == 0;
        let t0 = std::time::Instant::now();
        let mut next = enc.hand_over(&params(hdr)).expect("hand over");
        next.set_input_ring_depth(1);
        enc = next;
        let opened = t0.elapsed().as_secs_f64() * 1e3;
        let (submitted, first) = stream(&mut *enc, hdr);
        totals.push(opened + first);
        println!(
            "switch {i} hdr={hdr}: handed over {opened:.1} ms, first submit +{submitted:.1}, \
             first AU +{:.1}, total {:.1}",
            first - submitted,
            opened + first,
        );
    }
    for hdr in [true, false] {
        let t0 = std::time::Instant::now();
        enc = crate::open_video(&resolved, params(hdr)).expect("open");
        enc.set_input_ring_depth(1);
        let opened = t0.elapsed().as_secs_f64() * 1e3;
        let (_, first) = stream(&mut *enc, hdr);
        println!("opened anew, hdr={hdr}: total {:.1} ms", opened + first);
    }
    let worst = totals.iter().copied().fold(0.0, f64::max);
    assert!(worst < 200.0, "a switch took {worst:.1} ms");
}

/// Hardware: [`range_switches`] in HEVC. Run alone: it sets process env.
#[test]
#[ignore = "requires an NVIDIA GPU + driver with 10-bit HEVC, and punktfunk-encode-worker"]
fn nvenc_cuda_range_switches_keep_the_helpers() {
    range_switches(Codec::H265, 200_000_000);
}

/// Hardware: [`range_switches`] in PyroWave, on the same card.
#[cfg(feature = "pyrowave")]
#[test]
#[ignore = "requires an NVIDIA GPU, and punktfunk-encode-worker"]
fn pyrowave_range_switches_keep_the_worker() {
    range_switches(Codec::PyroWave, 1_000_000_000);
}

/// Hardware: log raw `NV_ENC_LOCK_BITSTREAM::frameAvgQP` (as `u32` and `i32`) across H.264,
/// HEVC (8-bit and 10-bit), and AV1 (8-bit and 10-bit) at high and starved bitrates, and write
/// the bitstreams under `PUNKTFUNK_SMOKE_DIR` when set so the coded slice/frame QP can be
/// checked beside the reported value.
///
/// `cargo test -p pf-encode --features nvenc --lib nvenc_cuda_frame_avg_qp_scale -- --ignored --nocapture`
#[test]
#[ignore = "requires an NVIDIA GPU + driver — run manually on an NVIDIA host"]
fn nvenc_cuda_frame_avg_qp_scale() {
    const W: u32 = 1280;
    const H: u32 = 720;
    let dir = std::env::var("PUNKTFUNK_SMOKE_DIR").ok();
    let frame = |flat: bool, i: u32| CapturedFrame {
        provenance: Default::default(),
        width: W,
        height: H,
        pts_ns: u64::from(i) * 16_666_667,
        format: PixelFormat::Bgra,
        payload: FramePayload::Cpu(if flat {
            vec![0u8; (W * H * 4) as usize]
        } else {
            crate::smoke_pattern::scroll_pattern(W as usize, H as usize, i as usize)
        }),
        cursor: None,
    };
    let cases = [
        (Codec::H264, 8u8, "h264-8", "h264"),
        (Codec::H265, 8u8, "hevc-8", "h265"),
        (Codec::H265, 10u8, "hevc-10", "h265"),
        (Codec::Av1, 8u8, "av1-8", "obu"),
        (Codec::Av1, 10u8, "av1-10", "obu"),
    ];
    for (codec, depth, tag, ext) in cases {
        for (label, bps, flat) in [
            ("flat-high", 100_000_000u64, true),
            ("scroll-high", 50_000_000, false),
            ("scroll-low", 500_000, false),
        ] {
            pf_zerocopy::cuda::make_current().expect("shared CUDA context current");
            let Ok(mut enc) = NvencCudaEncoder::open(
                codec,
                PixelFormat::Bgra,
                W,
                H,
                60,
                bps,
                true,
                depth,
                false,
                ChromaFormat::Yuv420,
                false,
                1,
                true,
                &Knobs::from_env(),
            ) else {
                println!("{tag} {label}: skipped (open unsupported on this GPU)");
                continue;
            };
            let mut qps = Vec::new();
            let mut stream = Vec::new();
            for i in 0..8u32 {
                enc.submit_indexed(&frame(flat, i), i).expect("submit");
                while let Some(au) = enc.poll().expect("poll") {
                    if let Some(qp) = enc.last_avg_qp() {
                        qps.push(qp);
                    }
                    stream.extend_from_slice(&au.data);
                }
            }
            enc.flush().ok();
            let signed: Vec<i32> = qps.iter().map(|&q| q as i32).collect();
            println!("{tag:7} {label:11} bps={bps:<9} raw_u32={qps:?} as_i32={signed:?}");
            assert!(!qps.is_empty(), "{tag} {label}: no QPs reported");
            if let Some(dir) = &dir {
                let path = format!("{dir}/qp-{tag}-{label}.{ext}");
                std::fs::write(&path, &stream).expect("write bitstream");
            }
        }
    }
}

//! The pyrowave-sys calls both PyroWave encoders make the same way: the status check, the log
//! forwarding, and the packetize step that turns an encoded frame into codec packets for
//! [`crate::pyrowave_wire`].

use anyhow::{bail, Result};
use pyrowave_sys as pw;
use std::ffi::{c_char, CStr};

/// Send the lines PyroWave and Granite log into `tracing`, target `pyrowave`, for the rest of
/// the process. Without it pyrowave drops them, and a failed open reports only its result code.
/// Errors arrive as warnings and warnings as info: the open's own error is the failure.
pub fn forward_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: `on_log` is a function for the life of the process and takes what pyrowave passes.
    ONCE.call_once(|| unsafe { pw::pyrowave_set_log_callback(Some(on_log)) });
}

/// # Safety
/// `msg` is null or a NUL-terminated string alive for the call.
unsafe extern "C" fn on_log(level: pw::pyrowave_log_level, msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    // SAFETY: the caller's contract.
    let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    let line = text.trim_end();
    match level {
        pw::pyrowave_log_level_PYROWAVE_LOG_ERROR => tracing::warn!(target: "pyrowave", "{line}"),
        pw::pyrowave_log_level_PYROWAVE_LOG_WARN => tracing::info!(target: "pyrowave", "{line}"),
        _ => tracing::debug!(target: "pyrowave", "{line}"),
    }
}

pub fn pw_check(r: pw::pyrowave_result, what: &str) -> Result<()> {
    if r == pw::pyrowave_result_PYROWAVE_SUCCESS {
        Ok(())
    } else {
        bail!("pyrowave {what} failed: result {r}")
    }
}

/// Packetize the frame `enc` last encoded into `bitstream` (resized to `cap`) and stamp the
/// colour bits on the first packet: `(offset, size)` per packet, and how many leading packets
/// are the head ([`crate::pyrowave_wire::HEAD_BANDS`]). Dense mode (`None`) is exactly one
/// packet; chunked mode is the sequence header, then one packet per block, for
/// [`crate::pyrowave_wire::AuLayout`] to pack.
///
/// # Safety
/// `enc` is a live encoder whose last encode has completed.
pub unsafe fn packetize(
    enc: pw::pyrowave_encoder,
    bitstream: &mut Vec<u8>,
    cap: usize,
    wire_chunk: Option<usize>,
    pq: bool,
) -> Result<(Vec<(usize, usize)>, usize)> {
    bitstream.resize(cap, 0);
    // SAFETY: the caller's contract.
    unsafe { packetize_into(enc, bitstream, cap, wire_chunk, pq) }
}

/// [`packetize`] into `bitstream`, which the encoder may fill up to `cap` bytes: a caller that
/// owns the AU's final buffer packetizes a dense AU straight into it.
///
/// # Safety
/// `enc` is a live encoder whose last encode has completed.
pub unsafe fn packetize_into(
    enc: pw::pyrowave_encoder,
    bitstream: &mut [u8],
    cap: usize,
    wire_chunk: Option<usize>,
    pq: bool,
) -> Result<(Vec<(usize, usize)>, usize)> {
    let mut out = Packets::default();
    // SAFETY: the caller's contract.
    unsafe { packetize_to(enc, bitstream, cap, wire_chunk, pq, &mut out) }?;
    Ok((out.spans, out.head))
}

/// One frame's codec packets. Kept by the encoder across frames, so packetizing reuses its
/// allocations.
#[derive(Default)]
pub struct Packets {
    raw: Vec<pw::pyrowave_packet>,
    /// `(offset, size)` per packet, into the bitstream.
    pub spans: Vec<(usize, usize)>,
    /// How many leading packets are the head ([`crate::pyrowave_wire::HEAD_BANDS`]).
    pub head: usize,
}

/// [`packetize_into`], filling `out` in place.
///
/// # Safety
/// `enc` is a live encoder whose last encode has completed.
pub unsafe fn packetize_to(
    enc: pw::pyrowave_encoder,
    bitstream: &mut [u8],
    cap: usize,
    wire_chunk: Option<usize>,
    pq: bool,
    out: &mut Packets,
) -> Result<()> {
    if bitstream.len() < cap {
        bail!(
            "pyrowave: {}-byte output under its {cap}-byte cap",
            bitstream.len()
        );
    }
    // A boundary of one byte closes a packet after every block.
    let boundary = if wire_chunk.is_some() { 1 } else { cap };
    let mut n: usize = 0;
    // SAFETY: the caller's contract; `n` outlives the call.
    let r = unsafe { pw::pyrowave_encoder_compute_num_packets(enc, boundary, &mut n) };
    pw_check(r, "compute_num_packets")?;
    if n == 0 || (wire_chunk.is_none() && n != 1) {
        bail!("pyrowave: unexpected packet count {n} at boundary {boundary}");
    }
    // `pyrowave_encoder_packetize` ignores `cap` in release builds (`(void)size`). Dense mode
    // is bounded by the check above; a datagram-aligned AU must fit `cap` as one packet too.
    if wire_chunk.is_some() {
        let mut whole: usize = 0;
        // SAFETY: the caller's contract; `whole` outlives the call.
        let r = unsafe { pw::pyrowave_encoder_compute_num_packets(enc, cap, &mut whole) };
        pw_check(r, "compute_num_packets")?;
        if whole != 1 {
            bail!("pyrowave: AU exceeds its {cap}-byte buffer ({whole} packets at that boundary)");
        }
    }
    let packets = &mut out.raw;
    packets.clear();
    packets.resize(n, pw::pyrowave_packet { offset: 0, size: 0 });
    let mut out_n: usize = 0;
    // SAFETY: the caller's contract; `packets` holds the `n` entries the encoder asked for and
    // `bitstream` the `cap` bytes it is told about.
    let r = unsafe {
        pw::pyrowave_encoder_packetize(
            enc,
            packets.as_mut_ptr(),
            boundary,
            &mut out_n,
            bitstream.as_mut_ptr() as *mut std::ffi::c_void,
            cap,
        )
    };
    pw_check(r, "packetize")?;
    packets.truncate(out_n.max(1));
    // Pyrowave's C API signals centred siting; both CSCs emit left-sited codes (BT.2020/PQ when
    // `pq`). Stamp them so VUI-honouring clients site chroma right.
    if let Some(p) = packets.first() {
        crate::pyrowave_wire::stamp_color_bits(bitstream, p.offset, pq);
    }
    let mut head: usize = 1;
    if wire_chunk.is_some() {
        // SAFETY: the caller's contract; `head` outlives the call.
        let r = unsafe {
            pw::pyrowave_encoder_compute_num_critical_packets(
                enc,
                crate::pyrowave_wire::HEAD_BANDS,
                boundary,
                0,
                &mut head,
            )
        };
        pw_check(r, "compute_num_critical_packets")?;
    }
    out.head = head.min(packets.len());
    out.spans.clear();
    out.spans.extend(packets.iter().map(|p| (p.offset, p.size)));
    Ok(())
}

/// Upstream's CPU decoder as a test oracle for the encoder backends' GPU tests.
#[cfg(any(test, feature = "test-support"))]
pub mod oracle {
    use pyrowave_sys as pw;

    /// Decode `aus` in order through one decoder (its `last_seq` carries across frames) and
    /// return each frame's Y, Cb and Cr planes.
    ///
    /// # Safety
    /// Needs a Vulkan compute device; every `au` is a whole dense AU (or an unwindowed one)
    /// for a `w`×`h` frame at `chroma444`.
    pub unsafe fn decode_planes(
        w: u32,
        h: u32,
        aus: &[&[u8]],
        chroma444: bool,
    ) -> Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        // SAFETY: the caller's contract; every handle below is created and destroyed here, and
        // every buffer the decoder writes is a local sized from the same `w`/`h`.
        unsafe {
            let mut dev: pw::pyrowave_device = std::ptr::null_mut();
            assert_eq!(
                pw::pyrowave_create_default_device(&mut dev),
                pw::pyrowave_result_PYROWAVE_SUCCESS
            );
            let (chroma, format) = if chroma444 {
                (
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_444,
                    pw::pyrowave_cpu_buffer_format_PYROWAVE_CPU_BUFFER_FORMAT_YUV444P,
                )
            } else {
                (
                    pw::pyrowave_chroma_subsampling_PYROWAVE_CHROMA_SUBSAMPLING_420,
                    pw::pyrowave_cpu_buffer_format_PYROWAVE_CPU_BUFFER_FORMAT_YUV420P,
                )
            };
            let dinfo = pw::pyrowave_decoder_create_info {
                device: dev,
                width: w as i32,
                height: h as i32,
                chroma,
                fragment_path: false,
            };
            let mut dec: pw::pyrowave_decoder = std::ptr::null_mut();
            assert_eq!(
                pw::pyrowave_decoder_create(&dinfo, &mut dec),
                pw::pyrowave_result_PYROWAVE_SUCCESS
            );
            let (cw, ch) = if chroma444 { (w, h) } else { (w / 2, h / 2) };
            let mut out = Vec::with_capacity(aus.len());
            for (i, au) in aus.iter().enumerate() {
                assert_eq!(
                    pw::pyrowave_decoder_push_packet(dec, au.as_ptr() as *const _, au.len()),
                    pw::pyrowave_result_PYROWAVE_SUCCESS,
                    "frame {i} was rejected by the decoder"
                );
                assert!(
                    pw::pyrowave_decoder_decode_is_ready(dec, false),
                    "frame {i} never became decodable"
                );
                let mut y = vec![0u8; (w * h) as usize];
                let mut cb = vec![0u8; (cw * ch) as usize];
                let mut cr = vec![0u8; (cw * ch) as usize];
                let mut buf: pw::pyrowave_cpu_buffer = std::mem::zeroed();
                buf.format = format;
                buf.width = w as i32;
                buf.height = h as i32;
                buf.data = [
                    y.as_mut_ptr() as *mut _,
                    cb.as_mut_ptr() as *mut _,
                    cr.as_mut_ptr() as *mut _,
                ];
                buf.row_stride_in_bytes = [w as usize, cw as usize, cw as usize];
                buf.plane_size_in_bytes = [y.len(), cb.len(), cr.len()];
                assert_eq!(
                    pw::pyrowave_decoder_decode_cpu_buffer_synchronous(dec, &buf),
                    pw::pyrowave_result_PYROWAVE_SUCCESS,
                    "frame {i} failed to decode"
                );
                out.push((y, cb, cr));
            }
            pw::pyrowave_decoder_destroy(dec);
            pw::pyrowave_device_destroy(dev);
            out
        }
    }

    /// Mean of each plane of one decoded frame.
    pub fn plane_means(planes: &(Vec<u8>, Vec<u8>, Vec<u8>)) -> (f64, f64, f64) {
        let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
        (mean(&planes.0), mean(&planes.1), mean(&planes.2))
    }
}

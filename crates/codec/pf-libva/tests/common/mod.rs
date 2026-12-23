//! What the native encoder's hardware tests share: the moving picture, the loss they
//! recover from, and the slices a second decoder checks.

use pf_libva::encode::open;
use pf_libva::encode::CodecParams;
use pf_libva::encode::Encoder;
use pf_vaapi::enc_params::SessionParams;

/// A moving edge, so successive frames actually differ — an encoder fed identical
/// pictures can emit almost nothing and still look like it works.
pub fn frame(width: usize, height: usize, phase: usize) -> (Vec<u8>, Vec<u8>) {
    let mut y = vec![16u8; width * height];
    for (row, line) in y.chunks_mut(width).enumerate() {
        for (col, px) in line.iter_mut().enumerate() {
            if (col + phase * 8) % 64 < 32 || row % 48 < 8 {
                *px = 235;
            }
        }
    }
    (y, vec![128u8; width * height / 2])
}

/// Pictures 0..12 with every slot distrusted before picture 6 and no anchor given: the
/// chain goes on from the newest picture, no IDR comes unasked, and no later picture is
/// an anchor candidate. Returns every access unit in wire order.
pub fn encode_past_distrust(enc: &mut Encoder, width: usize, height: usize) -> Vec<Vec<u8>> {
    (0..12)
        .map(|i| {
            if i == 6 {
                enc.distrust(u32::MAX);
            }
            let (y, uv) = frame(width, height, i);
            enc.write_nv12(&y, &uv).expect("fill");
            enc.encode(i == 0).expect("encode");
            let pic = enc
                .collect(true)
                .expect("collect")
                .expect("a picture per encode");
            assert_eq!(pic.is_idr, i == 0, "picture {i}");
            assert_eq!(enc.slots().is_empty(), i >= 6, "anchor candidates at {i}");
            pic.bytes
        })
        .collect()
}

/// Pictures 0..13 with 8 and 9 lost: after 9, every slot from 8 on is distrusted and 10 is
/// predicted from the newest pre-loss slot, which must hold 7. Returns every access unit in
/// wire order; the caller drops 8 and 9 as the client would.
pub fn encode_through_a_loss(enc: &mut Encoder, width: usize, height: usize) -> Vec<Vec<u8>> {
    let encode = |enc: &mut Encoder, i: usize, anchor: Option<usize>| {
        let (y, uv) = frame(width, height, i);
        enc.write_nv12(&y, &uv).expect("fill");
        match anchor {
            Some(slot) => enc.encode_anchored(slot).expect("anchored encode"),
            None => enc.encode(i == 0).expect("encode"),
        }
        let pic = enc
            .collect(true)
            .expect("collect")
            .expect("a picture per encode");
        assert_eq!(pic.is_idr, i == 0, "picture {i}");
        assert_eq!(pic.recovery_anchor, anchor.is_some());
        assert_eq!(pic.wire, i as i64);
        pic.bytes
    };
    let mut aus = Vec::new();
    for i in 0..10 {
        aus.push(encode(enc, i, None));
    }
    // Stands in for `plan_slot_recovery` on the session's slots: taint everything from 8
    // on, anchor on the newest before it.
    let refs = enc.slots();
    let tainted = refs
        .iter()
        .filter(|&&(_, wire)| wire >= 8)
        .fold(0u32, |m, &(slot, _)| m | 1 << slot);
    let (anchor, anchor_wire) = refs
        .iter()
        .copied()
        .filter(|&(_, wire)| wire < 8)
        .max_by_key(|&(_, wire)| wire)
        .expect("a pre-loss slot survives");
    assert_eq!(anchor_wire, 7);
    enc.distrust(tainted);
    aus.push(encode(enc, 10, Some(anchor)));
    for i in 11..13 {
        aus.push(encode(enc, i, None));
    }
    aus
}

/// The payload of each annex-B NAL unit, behind either length of start code.
pub fn nals(au: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = (0..au.len().saturating_sub(3))
        .filter(|&i| au[i..i + 3] == [0, 0, 1])
        .map(|i| i + 3)
        .collect();
    let ends = starts.iter().skip(1).map(|&s| s - 3).chain([au.len()]);
    starts.iter().zip(ends).map(|(&s, e)| &au[s..e]).collect()
}

/// A diagonal ramp in tight NV12 rows, moving by `phase`. No two rows of a slice's height
/// apart look alike, so a slice decoded into the wrong place is far off its input.
fn ramp(width: usize, rows: usize, phase: usize) -> (Vec<u8>, Vec<u8>) {
    let wave = |v: usize| {
        let v = v % 400;
        16 + v.min(400 - v) as u8
    };
    let y = (0..rows)
        .flat_map(|row| (0..width).map(move |col| wave(col / 4 + row + phase * 6)))
        .collect();
    let uv = (0..rows / 2)
        .flat_map(|row| {
            (0..width).map(move |i| wave(row + if i % 2 == 0 { 0 } else { 100 } + phase * 3))
        })
        .collect();
    (y, uv)
}

/// The lowest PSNR of any 16-row band of any picture.
fn worst_band_db(decoded: &[u8], sent: &[u8], width: usize) -> f64 {
    decoded
        .chunks(width * 16)
        .zip(sent.chunks(width * 16))
        .map(|(a, b)| {
            let err: u64 = a
                .iter()
                .zip(b)
                .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
                .sum();
            let mse = err as f64 / a.len() as f64;
            10.0 * (255.0 * 255.0 / mse.max(1e-6)).log10()
        })
        .fold(f64::INFINITY, f64::min)
}

/// Encode a moving picture at both sizes with 1, 4, 8, 16 and 32 slices asked. Each access unit
/// holds the count the session states, and ffmpeg's software decoder, told to stop at the first
/// error, gives back every picture as it went in. `is_slice` reads a NAL unit's payload; `plan`
/// is the client's planner.
pub fn every_slice_decodes(
    codec: CodecParams,
    demuxer: &str,
    is_slice: fn(&[u8]) -> bool,
    plan: fn(&[Vec<u8>], usize),
) {
    const FRAMES: usize = 20;
    for (w, h, mbps) in [(1920usize, 1080usize, 40), (3840, 2160, 120)] {
        for asked in [1, 4, 8, 16, 32] {
            let p = SessionParams {
                width: w as u32,
                height: h as u32,
                fps_num: 60,
                fps_den: 1,
                bitrate_bps: mbps * 1_000_000,
                slots: 4,
                max_num_reorder_frames: 0,
                initial_qp: 26,
                vbv_frames: 1.0,
                full_range: false,
                slices: asked,
            };
            let mut enc = open(p, codec).expect("an encoder");
            let cut = enc.slice_count();
            assert!(
                cut >= 1 && cut <= asked as usize,
                "asked {asked}, cut {cut}"
            );
            let (mut aus, mut sent) = (Vec::new(), Vec::new());
            for i in 0..FRAMES {
                // The surface is padded to 16 rows, and the padding continues the ramp.
                let (y, uv) = ramp(w, h.next_multiple_of(16), i);
                enc.write_nv12(&y, &uv).expect("fill");
                enc.encode(i == 0).expect("encode");
                let au = enc
                    .collect(true)
                    .expect("collect")
                    .expect("a picture")
                    .bytes;
                let slices = nals(&au).into_iter().filter(|n| is_slice(n)).count();
                assert_eq!(slices, cut, "{w}x{h}, asked {asked}, picture {i}");
                aus.push(au);
                sent.extend_from_slice(&y[..w * h]);
                sent.extend_from_slice(&uv[..w * h / 2]);
            }
            plan(&aus, cut);
            let decoded = decode(&aus.concat(), demuxer, &format!("{w}x{h}-{asked}"));
            assert_eq!(decoded.len(), sent.len(), "every picture, whole");
            let worst = worst_band_db(&decoded, &sent, w);
            println!(
                "SLICES {demuxer} {w}x{h} asked={asked} cut={cut} low_power={} bytes={} \
                 decoded={FRAMES} worst_band={worst:.1}dB",
                enc.low_power(),
                aus.iter().map(Vec::len).sum::<usize>(),
            );
            assert!(worst > 30.0, "{w}x{h}, asked {asked}: {worst:.1} dB");
        }
    }
}

/// The stream as ffmpeg's software decoder reads it, in NV12; any decode error fails.
fn decode(stream: &[u8], demuxer: &str, name: &str) -> Vec<u8> {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("pf-slices-{}-{name}.{demuxer}", std::process::id()));
    std::fs::write(&path, stream).expect("write the stream");
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-f",
            demuxer,
        ])
        .arg("-i")
        .arg(&path)
        .args([
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "nv12",
            "-",
        ])
        .output()
        .expect("ffmpeg runs");
    let _ = std::fs::remove_file(&path);
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && log.is_empty(), "{name}: {log}");
    out.stdout
}

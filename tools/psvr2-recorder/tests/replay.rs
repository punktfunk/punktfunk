//! A recording made of invented packets goes through `psvr2-recorder --replay`.

use std::process::Command;

use pf_psvr2::recording::{Stream, Writer};
use pf_psvr2::sense::{crc32, led_phase, led_report, LedBlink};

const MS: u64 = 1_000_000;

fn put(b: &mut [u8], at: usize, bytes: &[u8]) {
    b[at..at + bytes.len()].copy_from_slice(bytes);
}

/// Two motion samples, the newest at `time_us`, from a headset that is worn.
fn motion(time_us: u32) -> Vec<u8> {
    let mut b = vec![0; 32 + 2 * 24];
    b[1] = 1;
    for sample in [32, 56] {
        put(&mut b, sample + 8, &8192i16.to_le_bytes());
    }
    put(&mut b, 32, &(time_us - 500).to_le_bytes());
    put(&mut b, 56, &time_us.to_le_bytes());
    b
}

/// The head level, half a metre above where the tracker began.
fn pose(time_us: u32) -> Vec<u8> {
    let mut b = vec![0; 512];
    put(&mut b, 0, b"SLP\x01");
    put(&mut b, 8, &time_us.to_le_bytes());
    put(&mut b, 20, &0.5f32.to_le_bytes());
    let half = std::f32::consts::FRAC_1_SQRT_2;
    put(&mut b, 28, &half.to_le_bytes());
    put(&mut b, 40, &(-half).to_le_bytes());
    b
}

fn lights(time_us: u32, counter: u32, counts: [u8; 4]) -> Vec<u8> {
    let mut b = vec![0; 36_944];
    put(&mut b, 0, b"LD");
    put(&mut b, 8, &time_us.to_le_bytes());
    put(&mut b, 20, &counter.to_le_bytes());
    (0..4).for_each(|camera| b[64 + camera * 9220] = counts[camera]);
    b
}

/// One message with the block of four lenses and three links.
fn camera_calibration() -> Vec<u8> {
    let mut block = vec![0; 2048];
    put(&mut block, 0, b"SIE\x01\x00\x08");
    (block[15], block[16]) = (4, 3);
    for id in 0..4u32 {
        let lens = 24 + id as usize * 228;
        put(&mut block, lens, &id.to_le_bytes());
        put(&mut block, lens + 4, &1016u16.to_le_bytes());
        put(&mut block, lens + 6, &1016u16.to_le_bytes());
        for (at, value) in [(8, 400.5f32), (16, 508.0), (24, 401.5), (28, 507.0)] {
            put(&mut block, lens + at, &value.to_le_bytes());
        }
    }
    // The cameras in a row, all looking ahead.
    for (n, (to, from, apart)) in [(0, 1, 0.05f32), (2, 3, 0.1), (2, 0, 0.15)]
        .iter()
        .enumerate()
    {
        let link = 24 + 4 * 228 + n * 52;
        (block[link], block[link + 1]) = (*to, *from);
        for (at, value) in [(4, 1.0), (20, 1.0), (36, 1.0), (40, *apart)] {
            put(&mut block, link + at, &value.to_le_bytes());
        }
    }
    let mut b = vec![0; 2560];
    put(&mut b, 0, b"VD\x00\x02");
    put(&mut b, 4, &2560u32.to_le_bytes());
    b[8] = 1;
    put(&mut b, 32, &0x11u16.to_le_bytes());
    put(&mut b, 36, &2048u32.to_le_bytes());
    put(&mut b, 40, &44u32.to_le_bytes());
    put(&mut b, 44, &block);
    b
}

/// A controller's report as Bluetooth brings it.
fn controller(sequence: u32) -> Vec<u8> {
    let mut b = vec![0; 78];
    b[0] = 0x31;
    put(&mut b, 13, &sequence.to_le_bytes());
    let crc = crc32(&[0xA1], &b[..74]);
    put(&mut b, 74, &crc.to_le_bytes());
    b
}

fn light_command(phase: u8, sequence: u8, made_ms: u64) -> Vec<u8> {
    let blink = LedBlink {
        phase,
        sequence,
        period_id: 32,
        cycle_position: 0,
        cycle_length: 50_050_000,
    };
    led_report(1, 1, blink, made_ms as u32 * 1000).to_vec()
}

fn controller_calibration(part: u8) -> Vec<u8> {
    let mut b = vec![0; 64];
    (b[0], b[1]) = (0x05, part);
    for at in (2..60).step_by(2) {
        put(&mut b, at, &(at as i16 * 90).to_le_bytes());
    }
    b
}

/// Two seconds: the headset's clock is 7 s ahead of the recording's, and a light report is 25 ms
/// old when it arrives.
fn recording(left_after_the_end: u8) -> Vec<u8> {
    let mut w = Writer::new(Vec::new(), 1_766_000_000_000_000_000).unwrap();
    let mut put = |stream, at_ms: u64, data: &[u8]| w.write(stream, at_ms * MS, data).unwrap();
    let time_us = |ms: u64| (7_000_000 + ms * 1000) as u32;
    put(Stream::Note, 0, b"step=2.01 begins up=left,right");
    put(Stream::CameraCalibration, 1, &camera_calibration());
    put(Stream::LeftIn, 1, &controller_calibration(0x00));
    put(Stream::LeftIn, 1, &controller_calibration(0x81));
    for ms in (2..2000).step_by(2) {
        put(Stream::Status, ms, &motion(time_us(ms)));
        if ms == 4 {
            // An earlier reader left this one in the headset 52 minutes ago.
            let old = lights(time_us(ms).wrapping_sub(3_127_806_279), 9000, [200; 4]);
            put(Stream::Lights, ms, &old);
        }
        if ms % 20 == 0 {
            let n = (ms / 20) as u32;
            put(Stream::Slam, ms, &pose(time_us(ms - 10)));
            // The exposure 50 never arrives.
            if n != 50 {
                // The light comes with the first command, at 0.5 s, and should end at 1.6 s.
                let left = match ms {
                    0..=520 => 0,
                    1620.. => left_after_the_end,
                    _ => 9,
                };
                let counts = [left, 3, (n % 2) as u8 * 8, 0];
                let report = lights(time_us(ms) - 25_000, n, counts);
                put(Stream::Lights, ms, &report);
            }
            put(Stream::LeftIn, ms, &controller(n));
        }
        let (phase, number) = match ms {
            500 => (led_phase::PRESCAN, 1),
            1600 => (led_phase::ALL_OFF, 2),
            _ => continue,
        };
        put(Stream::LeftOut, ms + 1, &light_command(phase, number, ms));
    }
    let mut broken = controller(1);
    broken[20] ^= 1;
    put(Stream::RightIn, 1999, &broken);
    put(Stream::Picture, 1999, &[0; 256]);
    put(Stream::Picture, 1999, &[0; 520_448]);
    put(Stream::HeadsetOut, 2000, &[0; 16]);
    w.into_inner()
}

fn replay(name: &str, bytes: &[u8]) -> (bool, String) {
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&file, bytes).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_psvr2-recorder"))
        .args([std::ffi::OsStr::new("--replay"), file.as_os_str()])
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn a_recording_is_summed_up() {
    let (ok, text) = replay("whole.rec", &recording(0));
    assert!(ok);
    assert_eq!(text, include_str!("replay.txt"));
    let (_, text) = replay("stuck.rec", &recording(9));
    assert!(text.contains("LIGHTS STAYED ON"), "{text}");
}

#[test]
fn a_recording_cut_off_anywhere_still_tells_what_it_holds() {
    let whole = recording(0);
    for cut in [whole.len() - 1, whole.len() / 2, 5000] {
        let (ok, text) = replay("cut.rec", &whole[..cut]);
        assert!(ok && text.contains("4 cameras, 3 links"), "{cut}: {text}");
        assert!(text.ends_with("the recording ends in the middle of a packet\n"));
    }
    let (ok, text) = replay("other.rec", b"not a recording, only text");
    assert!(!ok && text.starts_with("Error: "), "{text}");
}

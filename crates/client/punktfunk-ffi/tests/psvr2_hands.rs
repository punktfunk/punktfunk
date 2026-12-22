//! A real sitting through the C calls, as the app feeds it, beside the same sitting fed to
//! `pf_psvr2::hands::Hands` directly: both must place the hands at the same spots, once the
//! floor's height is off the direct ones. Needs files outside the repository, so it is ignored:
//!
//! ```sh
//! PF_HANDS_RECORDING=sitting-hands-3.rec PF_HANDS_CALIBRATION=hands-calibration.json \
//! cargo test -p punktfunk-ffi --features hands,quic --release --test psvr2_hands -- --ignored
//! ```
#![cfg(all(feature = "hands", feature = "quic"))]

use std::ffi::CString;
use std::io::BufReader;
use std::ptr::null_mut as null;
use std::sync::Arc;

use pf_psvr2::hands::{Calibration, Hands};
use pf_psvr2::recording::{Reader, Stream};
use pf_psvr2::{Headset, Side};
use punktfunk_core::PunktfunkStatus;
use punktfunk_ffi::*;

const TICK_NS: i64 = 8_333_333;

#[test]
#[ignore = "needs PF_HANDS_RECORDING and PF_HANDS_CALIBRATION"]
fn the_c_calls_place_the_hands_as_the_module_does() {
    let env = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let path = env("PF_HANDS_CALIBRATION");
    let direct_headset = Arc::new(Headset::new());
    let direct = Hands::new(
        direct_headset.clone(),
        Calibration::read(path.as_ref()).unwrap(),
    )
    .unwrap();

    let h = punktfunk_psvr2_headset_new();
    // SAFETY: `h` and `c` are live until their frees at the end; every buffer passed is a local
    // or a record of the length given.
    unsafe {
        let c = punktfunk_psvr2_controllers_new(h);
        let file = CString::new(path).unwrap();
        assert_eq!(
            punktfunk_psvr2_controllers_hands(c, file.as_ptr()),
            PunktfunkStatus::Ok
        );
        let mut reader = Reader::new(BufReader::new(
            std::fs::File::open(env("PF_HANDS_RECORDING")).unwrap(),
        ))
        .unwrap();
        let mut parts: [[Option<Vec<u8>>; 2]; 2] = Default::default();
        // The floor's raw height, from the move at the start on.
        let mut floor_raw_m = None;
        let (mut next, mut compared, mut placed, mut worst) = (None::<i64>, 0u64, 0u64, 0f32);
        while let Some(r) = reader.next_record().unwrap() {
            let (t, data) = (r.t_ns as i64, &r.data[..]);
            // Both asked at the same moments, before each record is fed.
            let tick = next.get_or_insert(t);
            while *tick <= t {
                let mut state = PunktfunkVrState {
                    struct_size: std::mem::size_of::<PunktfunkVrState>() as u32,
                    ..Default::default()
                };
                assert_eq!(
                    punktfunk_psvr2_controllers_at(c, *tick, 0, &mut state),
                    PunktfunkStatus::Ok
                );
                for (i, body) in [state.left_hand, state.right_hand].iter().enumerate() {
                    let bit = [PUNKTFUNK_VR_STATE_LEFT_HAND, PUNKTFUNK_VR_STATE_RIGHT_HAND][i];
                    let place = direct.place_at([Side::Left, Side::Right][i], *tick);
                    let (Some(mut p), Some(floor_raw_m)) = (place, floor_raw_m) else {
                        continue;
                    };
                    p.position[1] -= floor_raw_m;
                    if state.present & bit == 0 {
                        continue;
                    }
                    compared += 1;
                    placed += u64::from(body.tracking == PUNKTFUNK_VR_TRACKING_TRACKED);
                    assert_eq!(body.tracking == PUNKTFUNK_VR_TRACKING_TRACKED, p.tracked);
                    let off = (0..3)
                        .map(|k| (body.position[k] - p.position[k]).abs())
                        .fold(0f32, f32::max);
                    worst = worst.max(off);
                }
                *tick += TICK_NS;
            }
            let (p, n) = (data.as_ptr(), data.len());
            match r.stream {
                Stream::Status => {
                    let _ = direct_headset.feed_motion(data, t);
                    punktfunk_psvr2_headset_feed_motion(h, p, n, t, null(), null());
                }
                Stream::Slam => {
                    if let Ok(Some(m)) = direct_headset.feed_pose(data, t) {
                        println!("{:.2} s  {m}", t as f64 * 1e-9);
                        floor_raw_m = Some(m.floor_raw_m);
                    }
                    punktfunk_psvr2_headset_feed_pose(h, p, n, t, null());
                }
                Stream::Lights => {
                    let _ = direct.lights(data, t);
                    punktfunk_psvr2_controllers_feed(
                        c,
                        PUNKTFUNK_PSVR2_SOURCE_LIGHTS,
                        p,
                        n,
                        t,
                        null(),
                    );
                }
                Stream::CameraCalibration => {
                    assert_ne!(direct.camera_calibration(data), Some(false));
                    let source = PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION;
                    assert_eq!(
                        punktfunk_psvr2_controllers_feed(c, source, p, n, t, null()),
                        PunktfunkStatus::Ok
                    );
                }
                Stream::LeftIn | Stream::RightIn => {
                    let i = usize::from(r.stream == Stream::RightIn);
                    let side = [Side::Left, Side::Right][i];
                    if data.first() == Some(&0x05) && n > 1 {
                        parts[i][usize::from(data[1] & 0x80 != 0)] = Some(data.to_vec());
                        if let [Some(a), Some(b)] = &parts[i] {
                            direct.calibrate(side, a, b);
                            punktfunk_psvr2_controllers_calibrate(
                                c,
                                i as u8,
                                a.as_ptr(),
                                b.as_ptr(),
                                a.len(),
                            );
                        }
                        continue;
                    }
                    direct.motion(side, data, t);
                    punktfunk_psvr2_controllers_feed(c, i as u8, p, n, t, null());
                }
                _ => {}
            }
        }
        let mut status = PunktfunkPsvr2Hands::default();
        let last = next.unwrap();
        assert_eq!(
            punktfunk_psvr2_controllers_hands_status(c, last, &mut status),
            PunktfunkStatus::Ok
        );
        let direct_status = direct.status();
        println!(
            "{compared} answers compared, {placed} placed by the cameras, largest difference {worst} m; \
             light reports {} ({} direct), seen {} / {} ({} / {} direct)",
            status.exposures,
            direct_status.exposures,
            status.left.seen,
            status.right.seen,
            direct_status.hands[0].seen,
            direct_status.hands[1].seen
        );
        assert!(placed > 100_000, "{placed}");
        assert_eq!(worst, 0.0);
        assert_eq!(status.exposures, direct_status.exposures);
        assert_eq!(
            [status.left.seen, status.right.seen],
            direct_status.hands.map(|s| s.seen)
        );
        // The end: hands off, then no tracker once the offs went.
        assert_eq!(
            punktfunk_psvr2_controllers_hands(c, std::ptr::null()),
            PunktfunkStatus::Ok
        );
        punktfunk_psvr2_controllers_free(c);
        punktfunk_psvr2_headset_free(h);
    }
}

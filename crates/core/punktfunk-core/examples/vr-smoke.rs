//! A VR session from the command line: dial with the VR bit and a headset, count frames and
//! the frames that carry a render pose, then end as the user's stop does, or as a drop with
//! `--drop`. No decode, no presentation. Writes a new identity to `CERT` and `KEY` when they
//! do not exist, so a host can trust it.
//!
//! Usage: `vr-smoke <host> <port> <CERT> <KEY> [seconds] [--drop]`

use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::v2::vr::VrHeadset;
use punktfunk_core::{Mode, PunktfunkError};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: vr-smoke <host> <port> <CERT> <KEY> [seconds] [--drop]");
        std::process::exit(2);
    }
    let host = args[1].clone();
    let port: u16 = args[2].parse().expect("port");
    let (cert, key) = (&args[3], &args[4]);
    let secs: u64 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(20);
    let drop_only = args.iter().any(|a| a == "--drop");
    if !std::path::Path::new(cert).exists() {
        let (c, k) = punktfunk_core::quic::endpoint::generate_identity().expect("identity");
        std::fs::write(cert, c).expect("write the cert");
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        // The key is the identity a host trusts: only its owner reads it.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let written = opts.open(key).and_then(|mut f| {
            use std::io::Write;
            f.write_all(k.as_bytes())
        });
        written.expect("write the key");
    }
    let identity = (
        std::fs::read_to_string(cert).expect("read the cert"),
        std::fs::read_to_string(key).expect("read the key"),
    );
    // A PS VR2's panels side by side, at 90 Hz.
    let mode = Mode {
        width: 4000,
        height: 2040,
        refresh_hz: 90,
        refresh_mhz: 0,
    };
    let headset = VrHeadset {
        projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000, 120_000],
        peak_over_sdr_white: 1.0,
        gaze: false,
        controllers: [true, true],
    };
    let started = Instant::now();
    let client = match NativeClient::connect(ConnectParams {
        vr: Some(headset),
        identity: Some(identity),
        name: Some("vr-smoke".into()),
        ..ConnectParams::new(host, port, mode, Duration::from_secs(40))
    }) {
        Ok(client) => client,
        Err(PunktfunkError::Rejected(r, said)) => {
            println!("RESULT refused={r:?} id={}", said.reason_id);
            std::process::exit(2);
        }
        Err(e) => panic!("connect: {e:?}"),
    };
    println!("vr-smoke: answered {:?}", client.vr());
    let (mut frames, mut posed) = (0u64, 0u64);
    let mut first = None;
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        match client.next_frame(Duration::from_millis(100)) {
            Ok(f) => {
                frames += 1;
                posed += u64::from(client.render_pose(f.frame_index).is_some());
                first.get_or_insert_with(|| started.elapsed());
            }
            Err(PunktfunkError::NoFrame) => {}
            Err(e) => {
                eprintln!("vr-smoke: session ended: {e:?}");
                break;
            }
        }
    }
    let words = client.end_reject_words().map(|w| w.reason_id.clone());
    println!(
        "RESULT frames={frames} posed={posed} first_frame_ms={} ended={words:?}",
        first.map_or(0, |d| d.as_millis())
    );
    if !drop_only {
        client.disconnect_quit();
    }
    drop(client);
}

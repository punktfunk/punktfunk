//! `vr-fake-driver [FRAMES]`: connect to the host's VR socket and hand back FRAMES frames, or
//! frames until killed or the host asks SteamVR to quit. Prints what happened.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let Some(path) = pf_vr_proto::default_socket() else {
        eprintln!("vr-fake-driver needs HOME");
        return std::process::ExitCode::FAILURE;
    };
    let mut opts = vr_fake_driver::Options::new(path);
    opts.frames = std::env::args().nth(1).and_then(|n| n.parse().ok());
    opts.haptic_every = 90;
    match vr_fake_driver::run(&opts) {
        Ok(report) => {
            println!("{report:?}");
            std::process::ExitCode::SUCCESS
        }
        Err(failed) => {
            let (e, report) = *failed;
            eprintln!("vr link ended: {e}\n{report:?}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("vr-fake-driver runs on Linux only");
}

//! `vr-fake-driver [FRAMES]`: connect to the host's VR socket and hand back FRAMES frames, or
//! frames until killed. Prints what happened.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let mut opts = vr_fake_driver::Options::new(pf_vr_proto::socket_path(dir.as_ref()));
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

//! `vr-probe-host`: the host's end of the SteamVR driver, for a box run without punktfunk-host.
//!
//! It binds the VR socket, opens a session with a GBM pool on the render node, writes a head pose
//! that turns slowly, and reads each frame's marker: `hdr-app` (beside this file) draws a ramp in
//! each eye's top half and the frame number's 16 bits in its bottom half, over a green clear. A
//! frame without the ramp, or with one the compositor redrew, is the compositor's own. A game
//! frame is counted as mixed when its four marker reads (two rows, two eyes) disagree, early when
//! any read still shows the clear, and repeated, skipped or out of order against the game frame
//! before.
//!
//! usage: vr-probe-host [--seconds N] [--cycles K --on S --off S] [--xb24] [--eye WxH] [--hz N]
//!        [--node PATH] [--report S]

#[cfg(target_os = "linux")]
mod probe;
#[cfg(target_os = "linux")]
mod read;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match probe::run(std::env::args().skip(1).collect()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vr-probe-host: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("vr-probe-host runs on Linux only");
}

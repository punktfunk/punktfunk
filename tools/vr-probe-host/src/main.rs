//! `vr-probe-host`: the host's end of the SteamVR driver, for a box run without punktfunk-host.
//!
//! It binds the VR socket, opens a session with a GBM pool on the render node, writes a head pose
//! that turns slowly, prints each change of the driver's link and other-headset word, and reads
//! each frame's marker: `hdr-app` (beside this file) draws a ramp in each eye's top half and the
//! frame number's 16 bits in its bottom half, over a green clear. A frame without the ramp, or with
//! one the compositor redrew, is the compositor's own before the first game frame and after the
//! last; between two game frames it is broken. A game frame is counted as mixed when its four
//! marker reads (two rows, two eyes) disagree, early when any read still shows the clear, and
//! repeated, skipped or out of order against the game frame before. The driver's own frame number
//! must rise too. A mixed, early, broken, out-of-order, unordered or unread frame fails the run.
//!
//! `--poses mixed` writes fresh, 600 ms old and 300 ms ahead poses in turn, three seconds each;
//! each kind must see frames. A stale pose is lost tracking, so SteamVR shows its own frames then:
//! they count as lost, not broken. Just after tracking returns SteamVR may show an older game
//! frame again: such a step back counts as regained, not out of order.
//! `--head X,Y,Z` holds the head still there, in metres; `hdr-app` prints where a game finds it.
//! Only `--quit S` asks SteamVR to quit; a SteamVR process still running 20 s later fails the run.
//! `--shape X,Y` names the strongest shape. No marker is read then; each new shape is printed.
//!
//! usage: vr-probe-host [--seconds N] [--cycles K --on S --off S] [--xb24] [--eye WxH] [--hz N]
//!   [--node PATH] [--report S] [--poses fresh|mixed] [--head X,Y,Z] [--shape X,Y]
//!   [--window L,R,T,B in tangents, of the left eye; the right mirrors it] [--wait S] [--quit S]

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

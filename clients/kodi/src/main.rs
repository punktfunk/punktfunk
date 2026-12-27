//! `punktfunk-kodi`: the console UI and the stream on a CoreELEC box, started by the Kodi add-on
//! while Kodi itself is stopped.
//!
//! Kodi holds the display, so the two never run at once. The kernel decodes a stream onto its
//! video plane (`pf-amcodec`); this program draws the UI above it in `/dev/fb0` and reads pads,
//! keyboards, mice and remotes itself. Everything else is `pf-console-app`, which the Switch and
//! the PS5 share.

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
mod display;
#[cfg(target_os = "linux")]
mod keys;
#[cfg(target_os = "linux")]
mod pads;
#[cfg(target_os = "linux")]
mod title;
#[cfg(target_os = "linux")]
mod video;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    let options = title::Options::parse(std::env::args().skip(1))?;
    pf_console_app::run(title::platform(options)?)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("punktfunk-kodi runs on CoreELEC");
}

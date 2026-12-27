//! Holds the screen saver off through `org.freedesktop.ScreenSaver` from inside a flatpak.
//!
//! SDL asks only the Inhibit portal there. Steam's Game Mode has no portal for it and serves
//! this name itself, so on a Steam Deck SDL's own hold reaches nobody and the screen dims or
//! shows Steam's screen saver over a stream nobody touches. Outside a flatpak SDL calls this
//! name itself, and [`take`] does nothing.
//!
//! The sandbox must be allowed to talk to the name (`--talk-name` in the flatpak manifests).

use std::sync::mpsc;
use zbus::blocking::Connection;

const NAME: &str = "org.freedesktop.ScreenSaver";
const PATH: &str = "/org/freedesktop/ScreenSaver";

/// One hold. Dropping it gives the screen saver back.
pub struct ScreenHold {
    /// Its drop ends the thread that keeps the bus connection.
    _held: mpsc::Sender<()>,
}

/// Ask the session's screen saver to stay off until the hold is dropped. `None` outside a
/// flatpak. The call runs on a thread of its own: a name owner that never answers must not
/// stall the caller.
pub fn take() -> Option<ScreenHold> {
    if !std::path::Path::new("/.flatpak-info").exists() {
        return None;
    }
    let (held, released) = mpsc::channel::<()>();
    let thread = std::thread::Builder::new().name("screen-hold".into());
    let spawned = thread.spawn(move || match inhibit() {
        // The name's owner ends an inhibit when its caller leaves the bus, so the connection
        // is the hold. It lives until the sender is dropped.
        Ok(_bus) => {
            let _ = released.recv();
        }
        Err(e) => tracing::debug!(error = %e, "screen saver hold not taken"),
    });
    spawned.ok().map(|_| ScreenHold { _held: held })
}

fn inhibit() -> zbus::Result<Connection> {
    let bus = Connection::session()?;
    let why = ("Punktfunk", "a stream is running");
    bus.call_method(Some(NAME), PATH, Some(NAME), "Inhibit", &why)?;
    Ok(bus)
}

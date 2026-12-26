//! The battery of the device this client runs on, read for a stream's overlay.
//!
//! SDL asks the OS for it. On Linux that is a handful of D-Bus calls to UPower, each of which
//! blocks, so a thread reads it and the run loop never does.

use punktfunk_core::hud::{Battery, Stats};
use sdl3::sys::power::{SDL_GetPowerInfo, SDL_PowerState};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// Time between two reads. A charge that lasts an hour falls by half a percent in it.
const EVERY: Duration = Duration::from_secs(30);

/// Tells one stream's overlay the battery, at once and then every [`EVERY`], until dropped. The
/// drop waits for a read under way, so none runs after SDL is gone.
pub(super) struct BatteryWatch {
    stop: Option<mpsc::Sender<()>>,
    /// `None` when the OS gave no thread: the overlay then shows no battery.
    reader: Option<JoinHandle<()>>,
}

impl BatteryWatch {
    pub(super) fn start(hud: Arc<Stats>) -> Self {
        let (stop, stopped) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("pf-battery".into())
            .spawn(move || loop {
                hud.set_battery(read());
                if stopped.recv_timeout(EVERY) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            });
        BatteryWatch {
            stop: Some(stop),
            reader: reader.ok(),
        }
    }
}

impl Drop for BatteryWatch {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// The battery as the OS reports it now. Blocks.
fn read() -> Option<Battery> {
    // SDL's call is not thread safe, and each side of a split window has its own watch.
    static ONE_READ: Mutex<()> = Mutex::new(());
    let _one = ONE_READ.lock().unwrap_or_else(PoisonError::into_inner);
    let mut percent = -1;
    // SAFETY: `ONE_READ` keeps every other caller out, SDL is up while a watch lives, `percent`
    // is a live local, and null leaves out the seconds.
    let state = unsafe { SDL_GetPowerInfo(std::ptr::null_mut(), &mut percent) };
    battery(state, percent)
}

/// SDL's answer as the overlay's battery. `percent` is negative when the OS gives none.
fn battery(state: SDL_PowerState, percent: i32) -> Option<Battery> {
    let charging = match state {
        SDL_PowerState::ON_BATTERY => false,
        SDL_PowerState::CHARGING | SDL_PowerState::CHARGED => true,
        _ => return None,
    };
    let percent = u8::try_from(percent).ok()?.min(100);
    Some(Battery { percent, charging })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_is_a_known_charge_on_a_device_that_has_one() {
        let on = |percent, charging| Some(Battery { percent, charging });
        for (state, percent, want) in [
            (SDL_PowerState::ON_BATTERY, 18, on(18, false)),
            (SDL_PowerState::ON_BATTERY, 0, on(0, false)),
            (SDL_PowerState::CHARGING, 64, on(64, true)),
            (SDL_PowerState::CHARGED, 100, on(100, true)),
            (SDL_PowerState::ON_BATTERY, -1, None),
            (SDL_PowerState::NO_BATTERY, -1, None),
            (SDL_PowerState::UNKNOWN, 50, None),
            (SDL_PowerState::ERROR, 50, None),
        ] {
            assert_eq!(battery(state, percent), want, "{state:?} {percent}");
        }
    }
}

use super::{Cause, Verb};
use objc2_io_kit::{
    kIOMainPortDefault, kIOReturnSuccess, IOPMFindPowerManagement, IOPMSleepSystem, IOServiceClose,
};

/// The console user may sleep the Mac, as `pmset sleepnow` does.
pub(super) fn probe(verb: Verb) -> Result<(), Cause> {
    match verb {
        Verb::Sleep => Ok(()),
        Verb::Reboot | Verb::Shutdown => Err(Cause::NotSupported),
    }
}

/// A deliberate sleep overrides an idle assertion, the kind that holds a display awake.
pub(super) fn act(verb: Verb, _reason: &str) -> Result<(), Cause> {
    probe(verb)?;
    // SAFETY: `kIOMainPortDefault` is IOKit's constant default main port, read once.
    let port = IOPMFindPowerManagement(unsafe { kIOMainPortDefault });
    if port == 0 {
        return Err(Cause::Other(
            "IOPMFindPowerManagement: no power manager connection".into(),
        ));
    }
    let rc = IOPMSleepSystem(port);
    IOServiceClose(port);
    if rc == kIOReturnSuccess {
        Ok(())
    } else {
        Err(Cause::Other(format!("IOPMSleepSystem: {rc:#x}")))
    }
}

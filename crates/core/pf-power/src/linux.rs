use super::{answered, Cause, Verb};

/// One call on logind's `Manager`. `false` as the argument of an action makes a polkit challenge
/// fail instead of prompting; a `Can…` question takes none.
///
/// On a thread of its own: zbus blocks on its runtime, which panics on a tokio worker.
fn logind(method: &'static str, action: bool) -> Result<zbus::Message, String> {
    let call = move || {
        let bus = zbus::blocking::Connection::system()?;
        let name = Some("org.freedesktop.login1");
        let path = "/org/freedesktop/login1";
        let manager = Some("org.freedesktop.login1.Manager");
        match action {
            true => bus.call_method(name, path, manager, method, &(false,)),
            false => bus.call_method(name, path, manager, method, &()),
        }
    };
    std::thread::spawn(call)
        .join()
        .map_err(|_| "logind call thread panicked".to_string())?
        .map_err(|e: zbus::Error| e.to_string())
}

pub(super) fn probe(verb: Verb) -> Result<(), Cause> {
    let method = match verb {
        Verb::Sleep => "CanSuspend",
        Verb::Reboot => "CanReboot",
        Verb::Shutdown => "CanPowerOff",
    };
    let answer = logind(method, false);
    answered(answer.and_then(|m| m.body().deserialize().map_err(|e| e.to_string())))
}

/// A standing inhibitor, the caller's own included, makes logind refuse, and the error names it.
pub(super) fn act(verb: Verb, _reason: &str) -> Result<(), Cause> {
    let method = match verb {
        Verb::Sleep => "Suspend",
        Verb::Reboot => "Reboot",
        Verb::Shutdown => "PowerOff",
    };
    logind(method, true).map(|_| ()).map_err(Cause::Other)
}

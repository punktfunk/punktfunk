//! Puts the machine this process runs on to sleep, restarts it or shuts it down, and says
//! beforehand whether the system would allow it.
//!
//! [`probe`] and [`act`] use the caller's own rights: there is no helper, no polkit rule and no
//! elevation in here. A refusal is a [`Cause`], which each caller words for its own reader; its
//! `Display` is for a log.
//!
//! Linux asks logind over the system bus. Windows uses the interactive token's
//! `SeShutdownPrivilege`. macOS sleeps through IOKit and has no unprivileged public restart or
//! shutdown. Any other platform supports nothing.
//!
//! Both functions block on a D-Bus round trip or a system call: call them off the UI thread, and
//! from `spawn_blocking` on a tokio runtime.

#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(target_os = "windows", path = "windows.rs")]
#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "windows", target_os = "macos")),
    path = "other.rs"
)]
mod os;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Sleep,
    Reboot,
    Shutdown,
}

/// Why the system does not do a [`Verb`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// polkit would ask for a password: the account lacks the right, another user is signed in,
    /// or a program blocks it.
    Challenge,
    /// The machine or its platform has no such thing.
    NotSupported,
    /// logind did not answer; the bus's own words.
    NoLogind(String),
    /// The system's own words.
    Other(String),
}

impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cause::Challenge => f.write_str("polkit would ask for a password"),
            Cause::NotSupported => f.write_str("not supported on this platform"),
            Cause::NoLogind(e) => write!(f, "no logind: {e}"),
            Cause::Other(e) => f.write_str(e),
        }
    }
}

/// Whether [`act`] would be allowed `verb` now.
pub fn probe(verb: Verb) -> Result<(), Cause> {
    os::probe(verb)
}

/// Does `verb`. `reason` is what the Windows event log records for a restart or a shutdown.
/// `Ok` is the system taking it: a sleep can return before the machine is down or once it woke.
pub fn act(verb: Verb, reason: &str) -> Result<(), Cause> {
    os::act(verb, reason)
}

/// logind's answer to a `Can…` call. Only `yes` runs without a prompt.
#[cfg(any(target_os = "linux", test))]
fn answered(answer: Result<String, String>) -> Result<(), Cause> {
    match answer.as_deref() {
        Ok("yes") => Ok(()),
        Ok("challenge") => Err(Cause::Challenge),
        Ok("na") => Err(Cause::NotSupported),
        Ok(other) => Err(Cause::Other(format!("logind answered {other:?}"))),
        Err(e) => Err(Cause::NoLogind(e.into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loginds_yes_is_available() {
        let said = |answer: &str| answered(Ok(answer.into()));
        assert_eq!(said("yes"), Ok(()));
        assert_eq!(said("challenge"), Err(Cause::Challenge));
        assert_eq!(said("na"), Err(Cause::NotSupported));
        assert_eq!(
            said("no").unwrap_err().to_string(),
            "logind answered \"no\""
        );
        let gone = answered(Err("connection refused".into())).unwrap_err();
        assert_eq!(gone.to_string(), "no logind: connection refused");
    }

    /// The one platform whose answers do not depend on the machine that runs the test.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_sleeps_and_does_nothing_else() {
        assert_eq!(probe(Verb::Sleep), Ok(()));
        for verb in [Verb::Reboot, Verb::Shutdown] {
            assert_eq!(probe(verb), Err(Cause::NotSupported));
            assert_eq!(act(verb, "test"), Err(Cause::NotSupported));
        }
    }
}

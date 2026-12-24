//! The connect-path time budgets, in one place so "how long do we wait for a host" doesn't mean
//! two different things depending on which screen is in front of it.
use std::time::Duration;

use pf_client_core::library::Budget;

/// One reach attempt against a host — a handshake, the reachability dot, the wake flow's
/// "is it back yet?" probe — all asking "is it up *now*". On a LAN an up host answers well
/// inside this; an off one fails fast. Also the per-request TCP connect budget.
pub const PROBE: Duration = Duration::from_secs(3);

/// A stream's handshake. The host brings up its capture and encoder before it answers, and a
/// gamescope host does that behind any other client's session. The other clients wait 15 s too.
pub const CONNECT: Duration = Duration::from_secs(15);

/// An access request the host's operator has yet to decide. The host waits 180 s for its
/// operator, and this outlasts it, so the console hears the host's own answer.
pub const HOST_WAIT: Duration = Duration::from_secs(185);

/// A PIN ceremony. The host refuses at once when pairing is not armed and gives each step
/// 60 s, so only an address nothing answers at spends this.
pub const PAIR: Duration = Duration::from_secs(90);

/// The exit action's whole budget — connect, mTLS handshake and POST together.
///
/// Brutally short because the user is watching the app close and nothing on screen is waiting
/// for the answer: a host that cannot be told inside this stays up, which is the same outcome
/// as not asking. Affordable only because the exit action is now skipped entirely unless the
/// host answered its last reachability check, so this is a warm LAN peer or nothing.
pub const EXIT_ACTION: Duration = Duration::from_millis(200);

/// One host request that should already have an answer: a library listing, a `/launch`, a
/// `/serverinfo`. Not a wait for the host to become ready — that is [`HOST_WAIT`], spent by re-trying
/// requests with this budget rather than by stretching one of them.
pub const REQUEST: Duration = PROBE.saturating_mul(3);

/// Connect budget for the speed test's throwaway session. Longer than [`PROBE`] because the
/// host brings up a real encode session for it, and the user opened this screen expecting to wait —
/// but not [`HOST_WAIT`]: a host that needs minutes here has already answered the question.
pub const SPEED_TEST: Duration = Duration::from_secs(20);

/// The limits of one management request that may take `whole`: the connect gets [`PROBE`] of it,
/// or all of a shorter one.
pub fn limits(whole: Duration) -> Budget {
    Budget {
        connect: whole.min(PROBE),
        whole,
    }
}

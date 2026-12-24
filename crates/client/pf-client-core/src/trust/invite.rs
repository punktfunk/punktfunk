//! The invite a saved host is joined through.

use serde::{Deserialize, Serialize};

/// An invite as its link and the saved host carry it. `secret` and `rejoin` let their holder
/// knock at the host, so `Debug` leaves them out and no log line may name them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInvite {
    /// The invite server, `host[:port]`.
    pub server: String,
    /// The bytes behind the code in the invite's link.
    pub secret: [u8; 10],
    /// The rejoin token the host gave out at the last connect. `None` until the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejoin: Option<[u8; 16]>,
}

impl std::fmt::Debug for HostInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostInvite")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

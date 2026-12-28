//! The client's two certificate/key pairs, P-256 and ML-DSA-87, kept as PEMs in the app folder
//! by `trust::identity`, the store every punktfunk client keeps its identity in.
//!
//! Outside `settings.json` on purpose: a document that fails to parse can fall back to defaults
//! without silently discarding the identity every host has pinned.
use std::sync::OnceLock;

use anyhow::Result;
use pf_client_core::trust;
use punktfunk_core::client::{PqPin, PqTrust};

/// The P-256 identity in the app folder ([`trust::load_or_create_identity_in`]), which names this
/// console on a host that knew it before ML-DSA-87. The ML-DSA-87 one is loaded or made with it
/// ([`pq_identity`]), and this fails when it can't be: no host takes the console without it.
pub fn load_or_create_identity() -> Result<(String, String)> {
    load_or_create_pq_identity()?;
    trust::load_or_create_identity_in(&super::app_dir())
}

static PQ: OnceLock<(String, String)> = OnceLock::new();

/// The ML-DSA-87 identity in the app folder ([`trust::load_or_create_pq_identity_in`]). Read
/// once a process: a success is kept, a failure is tried again on the next call.
pub fn load_or_create_pq_identity() -> Result<&'static (String, String)> {
    if let Some(pq) = PQ.get() {
        return Ok(pq);
    }
    let pq = trust::load_or_create_pq_identity_in(&super::app_dir())?;
    Ok(PQ.get_or_init(|| pq))
}

/// The ML-DSA-87 identity this console shows every host. [`load_or_create_identity`] loads it
/// before the menu starts, so this never reads a file. A test gets one that is on no disk.
pub fn pq_identity() -> &'static (String, String) {
    #[cfg(test)]
    PQ.get_or_init(|| punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap());
    PQ.get().expect("the identity loads before any call")
}

/// [`pq_identity`] as a pairing offers it.
pub fn pq_offer() -> (&'static str, &'static str) {
    let (cert, key) = pq_identity();
    (cert, key)
}

/// What a dial trusts and presents ([`punktfunk_core::client::ConnectParams::pq`]):
/// [`pq_identity`], and `held`, the ML-DSA-87 pin of the host's record.
pub fn pq_trust(held: Option<PqPin>) -> PqTrust {
    PqTrust {
        identity: pq_identity().clone(),
        host_pin: held,
    }
}

/// The identity and pin a management call to the host named `name` goes out with, `held` being
/// the ML-DSA-87 pin its record holds: [`pq_identity`] and that pin. Without one the pin is
/// `name`, which only a host paired under its ML-DSA-87 fingerprint shows.
pub fn mgmt_certs(name: [u8; 32], held: Option<PqPin>) -> (&'static (String, String), [u8; 32]) {
    (pq_identity(), held.map_or(name, PqPin::fingerprint))
}

//! The client's two certificate/key pairs, P-256 and ML-DSA-87, kept as PEMs in the app folder
//! by `trust::identity`, the store every punktfunk client keeps its identity in.
//!
//! Outside `settings.json` on purpose: a document that fails to parse can fall back to defaults
//! without silently discarding the identity every host has pinned.
use std::sync::OnceLock;

use anyhow::Result;
use pf_client_core::trust;
use punktfunk_core::client::PqPin;

/// The P-256 identity in the app folder ([`trust::load_or_create_identity_in`]).
pub fn load_or_create_identity() -> Result<(String, String)> {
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

/// The ML-DSA-87 identity if this process already holds it. Never reads or makes the files, so a
/// menu-thread caller doesn't stall after a failed load.
pub fn pq_identity_loaded() -> Option<&'static (String, String)> {
    PQ.get()
}

/// [`load_or_create_pq_identity`], with a failure logged and read as no identity: the caller
/// stays on P-256.
pub fn pq_identity_or_log() -> Option<&'static (String, String)> {
    load_or_create_pq_identity()
        .inspect_err(
            |e| tracing::warn!(error = %format!("{e:#}"), "ML-DSA-87 identity unavailable"),
        )
        .ok()
}

/// The ML-DSA-87 identity as a pairing offers it, or `None`: the pairing stays on P-256.
pub fn pq_offer() -> Option<(&'static str, &'static str)> {
    pq_identity_or_log().map(|(cert, key)| (cert.as_str(), key.as_str()))
}

/// The identity and pin a management call to the host named `name` goes out with, `held` being
/// the ML-DSA-87 pin its record holds: this client's ML-DSA-87 identity, once this process holds
/// it, and that pin once one is held, else `p256` and the name ([`trust::mgmt_certs_of`]). A
/// pending pin counts: the host drops P-256 the moment it sees ML-DSA-87. A call with no name
/// stays on P-256 with no pin.
pub fn mgmt_certs(
    p256: &(String, String),
    name: Option<[u8; 32]>,
    held: Option<PqPin>,
) -> (&(String, String), Option<[u8; 32]>) {
    let Some(name) = name else {
        return (p256, None);
    };
    let pq = held.and_then(|_| pq_identity_loaded());
    let (identity, pin) = trust::mgmt_certs_of(p256, pq, name, held);
    (identity, Some(pin))
}

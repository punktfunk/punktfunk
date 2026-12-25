//! Client identity, the known-hosts (pinned fingerprint) store, and app settings —
//! re-exported from `pf-client-core` so the shell and the spawned `punktfunk-session`
//! binary share ONE `Settings`/`KnownHosts` shape over the same files
//! (`%APPDATA%\punktfunk`, or a non-empty `PUNKTFUNK_CONFIG_DIR`:
//! `client-windows-settings.json` / `client-known-hosts.json`).
//!
//! The shell is not the settings file's only writer (a session's window resize, the console
//! UI and the CLI save it too), so its edits go through `Settings::update`, under the file's
//! lock. Files from older WinUI shells still load via a serde alias in core.

pub use pf_client_core::trust::{
    access_error_message, approval_code, device_name, grouped, hex, learn_from_adverts, listed_at,
    load_or_create_identity, pair_and_save, pair_error_message, parse_hex32,
    request_access_and_save, request_needs_pin, sweep, HostEdit, JoinWords, KnownHosts, Presence,
    Settings, PRIVACY_POLICY_URL, PROBE_INTERVAL,
};

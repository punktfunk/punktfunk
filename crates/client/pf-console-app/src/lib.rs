//! The program the console clients share: the Switch, PS5 and webOS apps, each in its own repo.
//!
//! Below the run loop sit the model (`core`), the logger, the services, the session's stage and
//! pump, and the console service that answers `pf-console-ui`. All three clients use that half.
//! Above it sit the run loop, the media assembly and the `Platform` value; the Switch and PS5 run
//! the crate's, and webOS keeps its own run loop and media assembly over the lower half.
//!
//! A module keeps the path it has in the clients, so a client replaces its file with a re-export.
//! The crate names no console SDK and holds no `unsafe`; a client's own crates do both.
#![forbid(unsafe_code)]

pub mod core;
pub mod logger;
pub mod platform;
pub mod runtime;
pub mod service;
pub mod services;
pub mod session;

pub use runtime::run;

/// The process-default TLS provider ureq's agents resolve; `run` installs it, a probe calls this.
pub fn install_tls_provider() {
    punktfunk_core::tls::install_default_provider();
}

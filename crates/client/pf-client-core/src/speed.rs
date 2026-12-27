//! Network speed test: one decode-less connect, then the core's measurement.
//!
//! Shared by every shell that offers "Test network speed…" — the Windows client's speed
//! page and its `--headless --speed-test`, the Linux client's speed page, and the console
//! shell's host menu through the session binary. The measurement runs over the REAL data
//! plane, which is why it is a connect and not a synthetic socket: a path that carries QUIC
//! video is the path worth measuring. What it measures is
//! [`punktfunk_core::client::health::speed_test`]'s: the ceiling the bring-up ramp proved,
//! then one clean round under it.
//!
//! Where the answer goes is [`crate::settings::bitrate_layer`]'s: the layer the tested host
//! reads bitrate from (`design/client-settings-profiles.md` §5.3).

use punktfunk_core::client::health::{self, SpeedError};
use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::config::Mode;
use std::time::Duration;

pub use punktfunk_core::client::health::{
    recommended_kbps, CleanRound, Finding, HealthReport, SpeedReport,
};

/// Connect to `addr`:`port`, measure, and return the report. Blocking — call it on a
/// worker thread. `video_codecs` is the `CODEC_*` set this device decodes; a desktop passes
/// `video::decodable_codecs()`, the answer that needs no decode device, as nothing presents.
///
/// The connect is deliberately minimal: 720p60, no launch, host-default bitrate. Nothing
/// here presents a frame, and asking a host to spin up a 4K encode for a two-second
/// measurement would be rude to it and slower for us.
pub fn run_speed_probe(
    addr: &str,
    port: u16,
    fp_hex: Option<&str>,
    identity: (String, String),
    video_codecs: u8,
) -> Result<SpeedReport, String> {
    run_speed_probe_with(addr, port, fp_hex, identity, video_codecs, |_| {})
}

/// [`run_speed_probe`], reporting the round's live throughput (kbps) at every poll, for
/// a shell that draws the measurement as it happens.
pub fn run_speed_probe_with(
    addr: &str,
    port: u16,
    fp_hex: Option<&str>,
    identity: (String, String),
    video_codecs: u8,
    progress: impl FnMut(u32),
) -> Result<SpeedReport, String> {
    let c = connect_for_probe(addr, port, fp_hex, identity, video_codecs, false)?;
    health::speed_test(&c, progress).map_err(logged)
}

/// The whole network check ([`punktfunk_core::client::health::health_check`]) over a
/// diagnostic session: probes only. `video_codecs` as [`run_speed_probe`] takes it.
pub fn run_network_check_with(
    addr: &str,
    port: u16,
    fp_hex: Option<&str>,
    identity: (String, String),
    video_codecs: u8,
    progress: impl FnMut(u32),
) -> Result<health::HealthReport, String> {
    let c = connect_for_probe(addr, port, fp_hex, identity, video_codecs, true)?;
    health::health_check(&c, progress).map_err(logged)
}

/// The decode-less connect both measurements share: 720p60, no launch, host-default
/// bitrate — Automatic, which is what arms the bring-up ramp. Nothing presents, so every
/// other Hello field but the caller's `video_codecs` stays default too.
fn connect_for_probe(
    addr: &str,
    port: u16,
    fp_hex: Option<&str>,
    identity: (String, String),
    video_codecs: u8,
    probe_only: bool,
) -> Result<NativeClient, String> {
    // Pin the saved/advertised fingerprint when we have one; a manual host measures over TOFU.
    let pin = fp_hex.and_then(crate::trust::parse_hex32);
    let mode = Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let pq = pin.map(|name| crate::trust::pq_trust(&name)).transpose();
    pq.and_then(|pq| {
        NativeClient::connect(ConnectParams {
            video_codecs,
            // Same label a real session sends — a speed test against a host that doesn't know us
            // yet should knock under this device's name, not a fingerprint placeholder.
            name: Some(punktfunk_core::client::device_name()),
            pin,
            identity: Some(identity),
            pq: pq.flatten(),
            probe_only,
            on_pq_pin: pin.map(crate::trust::pq_keep),
            ..ConnectParams::new(addr, port, mode, Duration::from_secs(15))
        })
    })
    .inspect(|c| {
        if let (Some(name), Some(news)) = (pin, c.pq_pin) {
            crate::trust::keep_pq_pin(&name, news);
        }
    })
    .map_err(|e| {
        tracing::warn!(error = ?e, "speed test connect");
        match e {
            // The host said why: "pair again" and "update" call for different next steps.
            punktfunk_core::PunktfunkError::Rejected(reason, said) => {
                crate::trust::reject_message(reason, Some(&said))
            }
            punktfunk_core::PunktfunkError::Crypto => {
                pf_l10n::client::dial_fingerprint_changed().to_string()
            }
            _ => pf_l10n::client::speedtest_start_failed().to_string(),
        }
    })
}

/// [`speed_error`], with the cause in the log.
fn logged(e: SpeedError) -> String {
    tracing::warn!(error = ?e, "speed test");
    speed_error(e)
}

/// Why a measurement gave no figure, in the player's words. The caller logs the cause.
pub fn speed_error(e: SpeedError) -> String {
    match e {
        SpeedError::Request(_) => pf_l10n::client::speedtest_not_started_body(),
        SpeedError::Declined => pf_l10n::client::speedtest_declined_body(),
        SpeedError::Timeout => pf_l10n::client::speedtest_timeout_body(),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_l10n::client;

    /// Each kind of failure says its own message, in the app's language.
    #[test]
    fn a_failed_measurement_says_its_own_message() {
        let kinds = || {
            [
                SpeedError::Request(punktfunk_core::PunktfunkError::Closed),
                SpeedError::Declined,
                SpeedError::Timeout,
            ]
        };
        assert_eq!(
            kinds().map(speed_error),
            [
                client::speedtest_not_started_body(),
                client::speedtest_declined_body(),
                client::speedtest_timeout_body(),
            ]
        );
        pf_l10n::with_language("en-XA", || {
            for said in kinds().map(speed_error) {
                assert!(said.starts_with('['), "{said}");
            }
        });
    }
}

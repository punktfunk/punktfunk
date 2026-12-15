//! The network speed test over a session that streams nothing.
//!
//! [`dial_speed_probe`] opens a session that serves probes and builds no pipeline.
//! [`run_speed_probe`] measures it with core's ramp and clean round ([`health::speed_test`])
//! and words the answer for the shell. Both block, so a caller runs them on a worker thread.

use std::time::Duration;

use anyhow::{Context, Result};
use pf_console_ui::model::{CleanRound, SpeedPhase};
use punktfunk_core::client::health::{self, SpeedError, SpeedReport};
use punktfunk_core::client::{ConnectParams, NativeClient, PqTrust};
use punktfunk_core::config::Mode;
use punktfunk_core::quic;

/// Where the ramp stops climbing, kbit/s. A recommendation keeps 70 % of what the link proved,
/// and a console decodes far less than 70 % of this, so a faster link reads "at least" and the
/// advice does not change.
const RAMP_CEILING_KBPS: u32 = 320_000;

/// Opens the session [`run_speed_probe`] measures: the host serves probes from the data plane
/// and builds no display, encoder or seat, and nothing is decoded or presented. A throwaway
/// 720p mode, whole-AU delivery, no cursor, no HDR metadata, the host's own device label.
/// Blocks.
///
/// `pq` is this device's ML-DSA-87 offer, given only on a dial pinned to a saved record: the
/// pin the host answers with ([`NativeClient::pq_pin`]) is kept there.
///
/// `video_caps` is what the caller's own streams offer. Core counts delivered bytes after
/// decrypt, so the test measures the cipher a stream uses: a device without AES hardware
/// passes [`quic::VIDEO_CAP_CHACHA20`] and the others pass `0`.
pub fn dial_speed_probe(
    host: &str,
    port: u16,
    identity: (String, String),
    pin: Option<[u8; 32]>,
    pq: Option<PqTrust>,
    video_caps: u8,
    timeout: Duration,
) -> Result<NativeClient> {
    NativeClient::connect(dial_params(
        host, port, identity, pin, pq, video_caps, timeout,
    ))
    .context("speed test connect")
}

/// The dial's request. Only the automatic bitrate arms core's ramp, and only a probe-only
/// session lets it climb to the link rather than to what a 720p stream could use.
fn dial_params(
    host: &str,
    port: u16,
    identity: (String, String),
    pin: Option<[u8; 32]>,
    pq: Option<PqTrust>,
    video_caps: u8,
    timeout: Duration,
) -> ConnectParams {
    let mode = Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    ConnectParams {
        bitrate_kbps: 0,
        abr_probe_kbps: Some(RAMP_CEILING_KBPS),
        probe_only: true,
        video_caps,
        video_codecs: quic::CODEC_HEVC | quic::CODEC_H264,
        pin,
        identity: Some(identity),
        pq,
        ..ConnectParams::new(host, port, mode, timeout)
    }
}

/// Measures `client`, a [`dial_speed_probe`] session, and hangs up. Returns the phase the
/// shell moves to: [`SpeedPhase::Done`], or [`SpeedPhase::Failed`] with the reason in the
/// player's words. Blocks.
///
/// `progress` sees the live throughput, kbit/s, of the round under way.
pub fn run_speed_probe(client: &NativeClient, progress: impl FnMut(u32)) -> SpeedPhase {
    // Logged before the measurement: an empty result says here whether the session was sane.
    tracing::info!(
        "speed test connected: codec={} audio_ch={} resolved_bitrate_kbps={}",
        client.codec.bit(),
        client.audio_channels,
        client.resolved_bitrate_kbps,
    );
    let measured = health::speed_test(client, progress);
    // The host skips its keep-alive linger only after a quit; a plain drop makes it wait.
    client.disconnect_quit();
    match measured {
        Ok(report) => {
            let seen = report
                .clean
                .map(|c| c.outcome)
                .or(report.blast)
                .unwrap_or_default();
            // Both ends' counts say which side failed: no `host_bytes` is a host that sent
            // nothing, and `host_bytes` with no `recv_bytes` is the path or the decrypt.
            tracing::info!(
                "speed test result: ceiling_kbps={} wall={} recv_bytes={} host_bytes={} \
                 wire_packets_sent={} send_dropped={} loss_pct={:.2}",
                report.ceiling_kbps,
                report.wall,
                seen.recv_bytes,
                seen.host_bytes,
                seen.wire_packets_sent,
                seen.send_dropped,
                seen.loss_pct,
            );
            done(&report)
        }
        Err(e) => {
            tracing::warn!(error = ?e, "speed test");
            SpeedPhase::Failed(reason(&e))
        }
    }
}

/// The figures the shell shows: what the link carries, whether the ramp found its wall, the
/// clean round's loss, and the rate to recommend.
fn done(report: &SpeedReport) -> SpeedPhase {
    SpeedPhase::Done {
        throughput_kbps: report.ceiling_kbps,
        wall: report.wall,
        clean: report.clean.map(|c| CleanRound {
            rate_kbps: c.rate_kbps,
            loss_pct: c.loss_pct,
            jitter_us: c.jitter_us,
        }),
        recommended_kbps: health::recommended_kbps(report.ceiling_kbps),
        findings: Vec::new(),
    }
}

fn reason(e: &SpeedError) -> String {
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
    use punktfunk_core::client::ProbeOutcome;

    fn params(video_caps: u8) -> ConnectParams {
        dial_params(
            "192.0.2.1",
            47984,
            (String::new(), String::new()),
            None,
            None,
            video_caps,
            Duration::from_secs(1),
        )
    }

    #[test]
    fn the_dial_offers_the_video_caps_its_caller_streams_with() {
        for caps in [0, quic::VIDEO_CAP_CHACHA20] {
            assert_eq!(params(caps).video_caps, caps);
        }
    }

    #[test]
    fn a_speed_test_session_is_automatic_so_the_ramp_runs() {
        assert_eq!(params(0).bitrate_kbps, 0);
    }

    #[test]
    fn a_speed_test_session_streams_nothing_so_the_ramp_reaches_the_link() {
        assert!(params(0).probe_only);
    }

    #[test]
    fn the_ramp_stops_at_the_rate_a_console_can_use() {
        assert_eq!(params(0).abr_probe_kbps, Some(320_000));
    }

    fn proved(ceiling_kbps: u32, wall: bool, loss_pct: f32, jitter_us: u32) -> SpeedReport {
        let rate_kbps = health::clean_rate_kbps(ceiling_kbps);
        SpeedReport {
            ceiling_kbps,
            wall,
            clean: Some(health::CleanRound {
                rate_kbps,
                loss_pct,
                jitter_us,
                reorders: 0,
                outcome: ProbeOutcome::default(),
            }),
            blast: None,
        }
    }

    fn recommended(phase: &SpeedPhase) -> u32 {
        match phase {
            SpeedPhase::Done {
                recommended_kbps, ..
            } => *recommended_kbps,
            other => panic!("not an answer: {other:?}"),
        }
    }

    #[test]
    fn the_recommendation_is_cores_for_the_ceiling_the_ramp_proved() {
        for ceiling in [0, 9, 100_000, 412_345, 940_000] {
            let phase = done(&proved(ceiling, true, 0.0, 0));
            assert_eq!(recommended(&phase), health::recommended_kbps(ceiling));
        }
        assert_eq!(recommended(&done(&proved(412_345, true, 0.0, 0))), 288_638);
    }

    #[test]
    fn the_wall_and_the_clean_round_reach_the_shell() {
        let SpeedPhase::Done {
            throughput_kbps,
            wall,
            clean,
            findings,
            ..
        } = done(&proved(412_345, true, 0.4, 1_500))
        else {
            panic!("an answer");
        };
        assert_eq!(throughput_kbps, 412_345);
        assert!(wall, "the ramp found the link's wall");
        let clean = clean.expect("a ramp host gets a clean round");
        assert_eq!(clean.rate_kbps, 206_150);
        assert_eq!((clean.loss_pct, clean.jitter_us), (0.4, 1_500));
        assert!(findings.is_empty(), "a speed test names no finding");
    }

    #[test]
    fn a_host_without_a_ramp_shows_no_loss_figure() {
        let blast = ProbeOutcome {
            done: true,
            throughput_kbps: 90_000,
            ..ProbeOutcome::default()
        };
        let report = SpeedReport {
            ceiling_kbps: blast.throughput_kbps,
            blast: Some(blast),
            ..SpeedReport::default()
        };
        let SpeedPhase::Done {
            throughput_kbps,
            wall,
            clean,
            recommended_kbps,
            ..
        } = done(&report)
        else {
            panic!("an answer");
        };
        assert_eq!(throughput_kbps, 90_000);
        assert!(!wall, "a blast is a floor");
        assert_eq!(clean, None, "a blast's loss is the blast's");
        assert_eq!(recommended_kbps, 63_000);
    }

    #[test]
    fn a_failed_measurement_reads_the_language() {
        let failures = [
            SpeedError::Request(punktfunk_core::PunktfunkError::Closed),
            SpeedError::Declined,
            SpeedError::Timeout,
        ];
        pf_l10n::with_language("en-XA", || {
            for e in &failures {
                let said = reason(e);
                assert!(said.starts_with('['), "{e:?}: {said}");
            }
        });
    }
}

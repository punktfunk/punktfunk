//! Why a stream is dialled again without the player. The pump ends a stream with one terminal
//! [`SessionEvent`]; four dial the same host again: a lost link on the stream's [`Redial`],
//! a woken host that isn't ready yet inside its settle window, a codec out of decode rungs
//! with that codec excluded, and an HDR change the host can't make live. Every dial connects
//! in the HDR the stream was last asked for ([`SessionHandle::ask_hdr`]). [`restart_for`]
//! decides from the event and [`RestartFacts`]; `Shell::restart` in `stream.rs` performs it.
//! `None` ends the stream as the event says. The table test pins every branch.
//!
//! [`SessionHandle::ask_hdr`]: pf_client_core::session::SessionHandle::ask_hdr

use super::session::WAKE_SETTLE;
use super::{Redial, SessionEvent, StreamState};
use punktfunk_core::error::InviteError;
use std::time::{Duration, Instant};

/// How the stream's host is dialled again.
#[derive(Debug, PartialEq)]
pub(crate) enum Dial {
    /// After `wait`, carrying the budget that gave it on to the next stream.
    Redial { wait: Duration, redial: Redial },
    /// Dialled again while the host refuses, until `settle_until`.
    Wake { settle_until: Instant },
    /// Advertising none of the codecs in `exclude`.
    Fallback { exclude: u8 },
    /// In the HDR asked for, which the host could not turn the running stream to.
    Hdr,
}

impl Dial {
    /// The pump's wait before it dials: only a redial after a loss waits.
    pub(crate) fn wait(&self) -> Duration {
        match self {
            Dial::Redial { wait, .. } => *wait,
            Dial::Wake { .. } | Dial::Fallback { .. } | Dial::Hdr => Duration::ZERO,
        }
    }
}

/// A dial and what the shell does around it.
#[derive(Debug, PartialEq)]
pub(crate) struct Restart<'a> {
    pub dial: Dial,
    /// Hand back the pads and the capture first. A dial that never connected holds neither.
    pub release: bool,
    /// Dial at the mode the connector ended on: a mid-session reconfigure lives only there.
    pub connector_mode: bool,
    /// Dial without HDR ([`SessionParams::sdr`](pf_client_core::session::SessionParams::sdr)).
    pub sdr: bool,
    /// The console's `Reconnecting` line.
    pub phase: &'a str,
}

/// What the stream knows when a terminal event lands.
pub(crate) struct RestartFacts {
    /// The stream's redial budget, as it stands before this event.
    pub redial: Redial,
    /// The player cancelled the dial from the console.
    pub canceled: bool,
    /// The params' settle window, set once a wake re-dial opened it.
    pub settle_until: Option<Instant>,
    /// The codecs the params already exclude.
    pub exclude_codecs: u8,
    /// The stream was last asked for SDR, or connected without HDR.
    pub sdr: bool,
    pub now: Instant,
}

impl RestartFacts {
    pub(super) fn of(st: &StreamState) -> RestartFacts {
        RestartFacts {
            redial: st.redial.clone(),
            canceled: st.canceled,
            settle_until: st.params.settle_until,
            exclude_codecs: st.params.exclude_codecs,
            sdr: !st.handle.wants_hdr(),
            now: Instant::now(),
        }
    }
}

/// The restart `ev` calls for, or `None` when the stream ends as `ev` says. Single and browse
/// mode restart alike: single has no console to fall back to.
pub(crate) fn restart_for<'a>(ev: &'a SessionEvent, f: &RestartFacts) -> Option<Restart<'a>> {
    match ev {
        // A failed dial counts only as a redial's next attempt.
        SessionEvent::Lost(_)
        | SessionEvent::Failed {
            trust_rejected: false,
            refused: None,
            ..
        }
        | SessionEvent::JoinFailed {
            why: InviteError::ServerUnreachable | InviteError::Gone | InviteError::NoPath,
            ..
        } if !f.canceled => {
            let lost = matches!(ev, SessionEvent::Lost(_));
            if !lost && f.redial.asked() == 0 {
                return None;
            }
            let mut redial = f.redial.clone();
            let wait = redial.next(f.now)?;
            Some(Restart {
                dial: Dial::Redial { wait, redial },
                release: lost,
                connector_mode: true,
                sdr: f.sdr,
                phase: pf_l10n::client::notice_reconnecting(),
            })
        }
        SessionEvent::HostNotReady(_) if !f.canceled => Some(Restart {
            dial: Dial::Wake {
                settle_until: f.settle_until.unwrap_or(f.now + WAKE_SETTLE),
            },
            release: true,
            connector_mode: false,
            sdr: f.sdr,
            phase: pf_l10n::client::notice_host_not_ready_retry(),
        }),
        // Widened, never replaced: a second fallback must not re-offer what the first ruled out.
        // A cancelled stream never dials again, whatever ends it.
        SessionEvent::CodecFallback {
            exclude_codecs,
            msg,
            ..
        } if !f.canceled => Some(Restart {
            dial: Dial::Fallback {
                exclude: f.exclude_codecs | exclude_codecs,
            },
            release: true,
            connector_mode: true,
            sdr: f.sdr,
            phase: msg,
        }),
        SessionEvent::HdrRestart { hdr } if !f.canceled => Some(Restart {
            dial: Dial::Hdr,
            release: true,
            connector_mode: true,
            sdr: !hdr,
            phase: pf_l10n::client::dial_connecting(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::reject::RejectReason;

    const LOST: &str = "Connection lost. Reconnecting…";
    const WAKE: &str = "The host isn't ready to stream yet — trying again.";
    const FELL_BACK: &str = "This device couldn't decode HEVC. Reconnecting with another codec.";
    const CONNECTING: &str = "Connecting…";

    fn failed(trust_rejected: bool, refused: Option<RejectReason>) -> SessionEvent {
        SessionEvent::Failed {
            msg: "The host didn't answer".into(),
            trust_rejected,
            refused,
        }
    }

    #[test]
    fn each_terminal_event_restarts_as_the_shell_does() {
        let now = Instant::now();
        let s = Duration::from_secs;
        // A budget that already handed out `asked` waits.
        let budget = |asked| {
            let mut r = Redial::default();
            for _ in 0..asked {
                r.next(now);
            }
            r
        };
        let at = |asked| RestartFacts {
            redial: budget(asked),
            canceled: false,
            settle_until: None,
            exclude_codecs: 0,
            sdr: false,
            now,
        };
        let cancelled = |redials| RestartFacts {
            canceled: true,
            ..at(redials)
        };
        let redial = |wait, asked, release| {
            Some(Restart {
                dial: Dial::Redial {
                    wait: s(wait),
                    redial: budget(asked),
                },
                release,
                connector_mode: true,
                sdr: false,
                phase: LOST,
            })
        };
        let wake = |settle_until| {
            Some(Restart {
                dial: Dial::Wake { settle_until },
                release: true,
                connector_mode: false,
                sdr: false,
                phase: WAKE,
            })
        };
        let fallback = |exclude| {
            Some(Restart {
                dial: Dial::Fallback { exclude },
                release: true,
                connector_mode: true,
                sdr: false,
                phase: FELL_BACK,
            })
        };

        let lost = SessionEvent::Lost(Some("The connection dropped".into()));
        let ended = SessionEvent::Ended(None);
        let dial_failed = failed(false, None);
        let trust = failed(true, None);
        let refused = failed(false, Some(RejectReason::ProfileUnknown));
        let join = |why| SessionEvent::JoinFailed {
            msg: "No way to the host".into(),
            why,
        };
        let (away, over) = (join(InviteError::Gone), join(InviteError::Ended));
        let not_ready = SessionEvent::HostNotReady("capture is not up yet".into());
        let codec = SessionEvent::CodecFallback {
            exclude_codecs: 0b010,
            retry_caps: 0b101,
            msg: FELL_BACK.into(),
        };
        let to_sdr = SessionEvent::HdrRestart { hdr: false };
        let to_hdr = SessionEvent::HdrRestart { hdr: true };
        let hdr = |sdr| {
            Some(Restart {
                dial: Dial::Hdr,
                release: true,
                connector_mode: true,
                sdr,
                phase: CONNECTING,
            })
        };
        let open = now + s(3);
        let late = now + WAKE_SETTLE + s(5);

        let rows = [
            (
                "a lost link redials at once",
                &lost,
                at(0),
                redial(0, 1, true),
            ),
            (
                "a third loss waits the schedule's 2 s",
                &lost,
                at(2),
                redial(2, 3, true),
            ),
            (
                "a failed redial is the next attempt and releases nothing",
                &dial_failed,
                at(1),
                redial(1, 2, false),
            ),
            ("a failed first dial ends", &dial_failed, at(0), None),
            ("a spent schedule ends a lost link", &lost, at(5), None),
            (
                "a spent schedule ends a failed redial",
                &dial_failed,
                at(5),
                None,
            ),
            ("a trust-rejected redial ends", &trust, at(1), None),
            ("a refused redial ends", &refused, at(1), None),
            ("a host away at the first join ends", &away, at(0), None),
            (
                "a host that dropped off its invite server is joined again",
                &away,
                at(1),
                redial(1, 2, false),
            ),
            ("an ended invite is not joined again", &over, at(1), None),
            (
                "a host that ended the session is not redialled",
                &ended,
                at(1),
                None,
            ),
            ("a cancelled lost link ends", &lost, cancelled(0), None),
            (
                "a cancelled failed redial ends",
                &dial_failed,
                cancelled(1),
                None,
            ),
            (
                "wake-settle: the first refusal opens the window, at the launch's mode",
                &not_ready,
                at(0),
                wake(now + WAKE_SETTLE),
            ),
            (
                "wake-settle: a later refusal keeps the window",
                &not_ready,
                RestartFacts {
                    settle_until: Some(open),
                    ..at(0)
                },
                wake(open),
            ),
            (
                "wake-settle: an open window is kept, not shortened",
                &not_ready,
                RestartFacts {
                    settle_until: Some(late),
                    ..at(0)
                },
                wake(late),
            ),
            ("a cancelled wake ends", &not_ready, cancelled(0), None),
            (
                "a codec fallback widens the exclusion, at the connector's mode",
                &codec,
                RestartFacts {
                    exclude_codecs: 0b100,
                    ..at(0)
                },
                fallback(0b110),
            ),
            (
                "a cancelled stream's codec fallback ends",
                &codec,
                cancelled(0),
                None,
            ),
            (
                "an older host gets a restart in SDR, at the connector's mode",
                &to_sdr,
                at(0),
                hdr(true),
            ),
            (
                "and in HDR again",
                &to_hdr,
                RestartFacts { sdr: true, ..at(0) },
                hdr(false),
            ),
            ("a cancelled HDR restart ends", &to_sdr, cancelled(0), None),
            (
                "a lost link redials in the HDR asked last",
                &lost,
                RestartFacts { sdr: true, ..at(0) },
                Some(Restart {
                    sdr: true,
                    ..redial(0, 1, true).expect("a redial")
                }),
            ),
        ];
        for (name, ev, facts, want) in rows {
            assert_eq!(restart_for(ev, &facts), want, "{name}");
        }
    }

    #[test]
    fn only_a_redial_waits_before_it_dials() {
        let four = Duration::from_secs(4);
        let redial = Dial::Redial {
            wait: four,
            redial: Redial::default(),
        };
        assert_eq!(redial.wait(), four);
        let wake = Dial::Wake {
            settle_until: Instant::now(),
        };
        assert_eq!(wake.wait(), Duration::ZERO, "a wake re-dial after a redial");
        let fallback = Dial::Fallback { exclude: 0b010 };
        assert_eq!(fallback.wait(), Duration::ZERO, "a fallback after a redial");
    }
}

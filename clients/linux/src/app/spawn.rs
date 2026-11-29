//! The shell↔session handoff: every stream runs in the spawned `punktfunk-session`
//! Vulkan binary. This module is the TRANSLATION: a [`ConnectRequest`] becomes a
//! `ConnectPlan`, and the session's typed lifecycle events become the [`AppMsg`]s the relm4
//! app consumes — spinner until `{"ready":true}`, banner from the `{"error"|"ended": …}`
//! line, exit code 3 + `trust_rejected` routed to the re-pair PIN ceremony.
//!
//! Spawning, the argv, the stdout contract and the child handle live in
//! `pf_client_core::orchestrate` (design/client-architecture-split.md §3) — the WinUI shell
//! and the CLI spawn through the same code, so "what flags does a stream get" and
//! "what does ready mean" have exactly one answer.

use crate::app::AppMsg;
use crate::hosts::ConnectRequest;
use pf_client_core::orchestrate::{self, ConnectOutcome, ConnectPlan, SessionEvent, WhoPlays};

pub use orchestrate::{session_process, CancelHandle};

/// Spawns the session with `fp_hex` pinned and translates its lifecycle into [`AppMsg`]s.
///
/// `tofu` marks the plan's pin as an advertised one. The plan is
/// [`ConnectPlan::for_dial`]'s and supplies all effective settings, including preset
/// fullscreen policy. `dial.unlock` goes to the child's stdin and is wiped before this returns.
///
/// The caller takes the slot; [`AppMsg::SessionExited`] frees it. `Ok` is the child's
/// handle; `Err` reports a spawn failure before supervision starts, or this device's own host,
/// which is never streamed.
pub fn spawn_session(
    sender: relm4::Sender<AppMsg>,
    req: ConnectRequest,
    fp_hex: String,
    tofu: bool,
    mut dial: WhoPlays,
) -> Result<CancelHandle, String> {
    let Some(plan) = ConnectPlan::for_dial(&req, &fp_hex, tofu, &dial) else {
        tracing::info!(host = %req.host.addr, "stream to this device's own host refused");
        return Err(pf_l10n::client::error_local_nothing_to_stream().to_string());
    };
    let unlock = dial.unlock.take();
    let (cmd, spec) = orchestrate::session_command(&plan);
    let (mut error, mut ended) = (None::<orchestrate::SessionError>, None::<String>);
    let stderr = std::io::stderr();
    let child =
        orchestrate::spawn_child_with_unlock(
            cmd,
            spec,
            None,
            stderr,
            unlock,
            move |ev| match ev {
                SessionEvent::AwaitingApproval => {
                    let _ = sender.send(AppMsg::AwaitingApproval(req.clone()));
                }
                SessionEvent::Ready => {
                    let _ = sender.send(AppMsg::SessionReady {
                        req: req.clone(),
                        fp_hex: fp_hex.clone(),
                    });
                }
                SessionEvent::Error(e) => error = Some(e),
                SessionEvent::Ended(msg) => ended = Some(msg),
                // The brain persists the window size; this shell shows no live stats.
                SessionEvent::Window { .. } | SessionEvent::Stats(_) => {}
                SessionEvent::Exited(code) => {
                    let _ = sender.send(AppMsg::SessionExited {
                        req: req.clone(),
                        code,
                        error: error.take(),
                        ended: ended.take(),
                    });
                }
            },
        )?;
    tracing::info!(host = %plan.host.addr, port = plan.host.port, "session binary spawned");
    Ok(child)
}

/// Spawns the console and posts [`AppMsg::ConsoleExited`] with what its exit shows. `Err` is
/// the banner for a console that never started.
pub fn spawn_console(
    sender: relm4::Sender<AppMsg>,
    fullscreen: bool,
    until_no_pads: bool,
) -> Result<(), String> {
    let cmd = orchestrate::browse_command(fullscreen, until_no_pads);
    let (mut error, mut ended) = (None::<orchestrate::SessionError>, None::<String>);
    let on_event = move |ev: SessionEvent| match ev {
        SessionEvent::Error(e) => error = Some(e),
        SessionEvent::Ended(msg) => ended = Some(msg),
        SessionEvent::Exited(code) => {
            let outcome = ConnectOutcome::from_exit(code, error.take(), ended.take(), false);
            let banner = outcome.console_banner(None);
            let _ = sender.send(AppMsg::ConsoleExited(banner));
        }
        // This shell draws nothing for a ready, an approval wait or a stats line (the console
        // draws its own wait), and `spawn_child` saves the window size.
        SessionEvent::Ready
        | SessionEvent::AwaitingApproval
        | SessionEvent::Window { .. }
        | SessionEvent::Stats(_) => {}
    };
    orchestrate::spawn_child(cmd, None, None, std::io::stderr(), on_event)
        .map(drop)
        .map_err(|e| {
            tracing::error!(error = %e, "console did not launch");
            pf_l10n::client::dial_console_not_started().to_string()
        })
}

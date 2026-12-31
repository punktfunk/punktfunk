//! The shell↔session handoff: every stream runs in the spawned `punktfunk-session`
//! Vulkan binary. This module is the TRANSLATION: a connect's [`DialSpec`] becomes a
//! `ConnectPlan`, and the session's typed lifecycle events become the [`AppMsg`]s the relm4
//! app consumes — spinner until the `ready` line, with the host's `start` stage under
//! it, banner from the `error` or `ended` line, exit code 3 + `trust_rejected` routed to
//! the re-pair PIN ceremony.
//!
//! Spawning, the argv, the stdout contract and the child handle live in
//! `pf_client_core::orchestrate` (design/client-architecture-split.md §3) — the WinUI shell
//! and the CLI spawn through the same code, so "what flags does a stream get" and
//! "what does ready mean" have exactly one answer.

use crate::app::connect::SessionKey;
use crate::app::AppMsg;
use pf_client_core::orchestrate::{
    self, ConnectOutcome, ConnectPlan, DialSpec, Secrets, SessionEvent,
};

pub use orchestrate::{session_process, CancelHandle};

/// The profile a dial plays as: its own answer, else the saved pick.
pub fn plays_as(dial: &DialSpec) -> Option<String> {
    ConnectPlan::for_dial(dial).and_then(|plan| plan.profile)
}

/// Spawns the session for one dial of a connect and translates its lifecycle into
/// [`AppMsg`]s for session `key`.
///
/// The plan is [`ConnectPlan::for_dial`]'s and supplies all effective settings, including
/// preset fullscreen policy. The dial's unlock and the host's invite go to the child's stdin;
/// the unlock is wiped before this returns. `name` is the profile's display name, which the
/// session's window title shows.
///
/// The caller takes the slot; [`AppMsg::SessionExited`] frees it. `Ok` is the child's
/// handle; `Err` reports a spawn failure before supervision starts, or this device's own host,
/// which is never streamed.
pub fn spawn_session(
    sender: relm4::Sender<AppMsg>,
    key: SessionKey,
    mut dial: DialSpec,
    name: Option<String>,
) -> Result<CancelHandle, String> {
    let Some(plan) = ConnectPlan::for_dial(&dial) else {
        tracing::info!(host = %dial.req.host.addr, "stream to this device's own host refused");
        return Err(pf_l10n::client::error_local_nothing_to_stream().to_string());
    };
    let unlock = dial.who.unlock.take();
    let (mut cmd, spec) = orchestrate::session_command(&plan);
    if dial.take_over {
        cmd.arg(pf_client_core::profiles::TAKE_OVER_ARG);
    }
    if let Some(name) = name {
        cmd.arg(format!("{}={name}", orchestrate::PROFILE_NAME_ARG));
    }
    let (mut error, mut ended) = (None::<orchestrate::SessionError>, None::<String>);
    let stderr = std::io::stderr();
    let child = orchestrate::spawn_child_with(
        cmd,
        spec,
        None,
        stderr,
        Secrets::of(&plan, unlock),
        move |ev| match ev {
            SessionEvent::AwaitingApproval(code) => {
                let _ = sender.send(AppMsg::AwaitingApproval(key.clone(), code));
            }
            SessionEvent::Start(status) => {
                let _ = sender.send(AppMsg::SessionStarting(key.clone(), status));
            }
            SessionEvent::Ready => {
                let _ = sender.send(AppMsg::SessionReady(key.clone()));
            }
            SessionEvent::Muted(muted) => {
                let _ = sender.send(AppMsg::SessionMuted(key.clone(), muted));
            }
            SessionEvent::Error(e) => error = Some(e),
            SessionEvent::Ended(msg) => ended = Some(msg),
            // The brain persists the window size and a joined host; this shell shows no
            // live stats.
            SessionEvent::Window { .. } | SessionEvent::Joined(_) | SessionEvent::Stats(_) => {}
            SessionEvent::Exited(code) => {
                let _ = sender.send(AppMsg::SessionExited {
                    key: key.clone(),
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

/// Spawns the console and posts [`AppMsg::ConsoleExited`] with what its exit shows. The handle
/// asks it for the screen ([`orchestrate::HeldLink`]). `Err` is the banner for a console that
/// never started.
pub fn spawn_console(
    sender: relm4::Sender<AppMsg>,
    fullscreen: bool,
    until_no_pads: bool,
) -> Result<CancelHandle, String> {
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
        // This shell draws nothing for a ready, an approval wait, a stats or a sound line (the
        // console draws its own), and `spawn_child` saves the window size.
        SessionEvent::Ready
        | SessionEvent::AwaitingApproval(_)
        | SessionEvent::Start(_)
        | SessionEvent::Window { .. }
        | SessionEvent::Joined(_)
        | SessionEvent::Stats(_)
        | SessionEvent::Muted(_) => {}
    };
    let (stderr, secrets) = (std::io::stderr(), Secrets::console());
    orchestrate::spawn_child_with(cmd, None, None, stderr, secrets, on_event).map_err(|e| {
        tracing::error!(error = %e, "console did not launch");
        pf_l10n::client::dial_console_not_started().to_string()
    })
}

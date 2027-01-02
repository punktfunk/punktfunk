//! The shell↔session handoff: streams run in the spawned `punktfunk-session` binary,
//! spawned and supervised by `pf_client_core::orchestrate` like the GTK shell's. This module
//! adds what only this shell needs: CREATE_NO_WINDOW (the session keeps the console subsystem
//! for its stdout contract, and a GUI parent would otherwise pop a console window),
//! `--window-pos`, the log-file tee for the child's stderr, and [`SpawnEvent`]s for the app's
//! navigation closure.

use pf_client_core::orchestrate::{
    self, CancelHandle, ConnectOutcome, ConnectPlan, DialSpec, Secrets, SessionEvent,
};
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;

/// One event from the session child.
pub(crate) enum SpawnEvent {
    /// The host is asking its operator about this device; the child keeps waiting. Its text is
    /// the code the operator sees.
    AwaitingApproval(String),
    /// What the host waits on before the first picture.
    Start(punktfunk_core::quic::StartStatus),
    /// The child presented its first frame (its window is up and streaming), or the controllers
    /// of a pad session play on the host.
    Ready,
    /// One stats window for the session status page.
    Stats(Box<punktfunk_core::hud::StatsSnapshot>),
    /// Whether the host's sound is off on this device in a pad session whose host can send it.
    Muted(bool),
    /// The child exited (stdout EOF + reap; a kill lands here too), classified.
    Exited(ConnectOutcome),
}

/// Where a banner sends the user for a cause: the log's real location, else its file name.
pub(crate) fn log_hint() -> String {
    crate::logfile::path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "client.log".into())
}

/// Spawn the session binary for one dial of a connect and feed its lifecycle to `on_event`
/// from a reader thread. `slot` is the handle Disconnect and Cancel end the child by. The plan
/// is [`ConnectPlan::for_dial`]'s; the dial's unlock and the host's invite go to the child's
/// stdin, and the unlock is wiped before this returns. `Err` = the spawn itself failed (binary
/// missing?), or the host is this device's own, which is never streamed — surfaced as a connect
/// error by the caller.
///
/// The argv and the `--resolved-spec` come from [`orchestrate::session_command`], so this
/// shell's sessions run from the same effective (preset-aware) settings as every other one.
pub(crate) fn spawn_session(
    dial: DialSpec,
    slot: CancelHandle,
    on_event: impl FnMut(SpawnEvent) + Send + 'static,
) -> Result<(), String> {
    let label = format!("{}:{}", dial.req.host.addr, dial.req.host.port);
    let Some(mut plan) = ConnectPlan::for_dial(&dial) else {
        tracing::info!(host = %label, "stream to this device's own host refused");
        return Err(pf_l10n::client::error_local_nothing_to_stream().to_string());
    };
    plan.connect_timeout_secs = Some(orchestrate::DEFAULT_CONNECT_TIMEOUT_SECS);
    let (mut cmd, spec_path) = orchestrate::session_command(&plan);
    if dial.take_over {
        cmd.arg(pf_client_core::profiles::TAKE_OVER_ARG);
    }
    let secrets = Secrets::of(&plan, dial.who.unlock);
    spawn(cmd, spec_path, &label, slot, secrets, on_event)
}

/// Spawn the session binary in `--browse` mode: the console home, in the session window —
/// launches run as streams in that same window. The same stdout contract as a connect:
/// `ready` when the console window presents, `error` on a failed start, EOF on quit.
/// `until_no_pads` quits it once the last controller is gone. A link asks it for the screen
/// ([`orchestrate::HeldLink`]).
pub(crate) fn spawn_browse(
    fullscreen: bool,
    until_no_pads: bool,
    slot: CancelHandle,
    on_event: impl FnMut(SpawnEvent) + Send + 'static,
) -> Result<(), String> {
    let cmd = orchestrate::browse_command(fullscreen, until_no_pads);
    spawn(cmd, None, "console", slot, Secrets::console(), on_event)
        .map_err(|_| pf_l10n::client::dial_console_not_started().to_string())
}

/// Hand the shell window's position to the child (`--window-pos`) so the session window
/// opens on the same monitor, where the shell is — the hide/restore handoff then reads as
/// one window changing content instead of a window jumping displays.
fn add_window_pos(cmd: &mut Command) {
    if let Some((x, y)) = crate::shell_window::position() {
        cmd.arg("--window-pos").arg(format!("{x},{y}"));
    }
}

/// [`orchestrate::spawn_child_with`] with this shell's window flags and log tee, folding
/// the contract's `error`/`ended` lines and our own kill into [`SpawnEvent::Exited`].
fn spawn(
    mut cmd: Command,
    spec_path: Option<PathBuf>,
    label: &str,
    slot: CancelHandle,
    secrets: Secrets,
    mut on_event: impl FnMut(SpawnEvent) + Send + 'static,
) -> Result<(), String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    add_window_pos(&mut cmd);
    cmd.creation_flags(CREATE_NO_WINDOW);
    let (mut error, mut ended) = (None::<orchestrate::SessionError>, None::<String>);
    let cancel = slot.clone();
    let tee = crate::logfile::Tee;
    orchestrate::spawn_child_with(cmd, spec_path, Some(slot), tee, secrets, move |ev| {
        match ev {
            SessionEvent::AwaitingApproval(code) => on_event(SpawnEvent::AwaitingApproval(code)),
            SessionEvent::Start(status) => on_event(SpawnEvent::Start(status)),
            SessionEvent::Ready => on_event(SpawnEvent::Ready),
            SessionEvent::Stats(s) => on_event(SpawnEvent::Stats(s)),
            SessionEvent::Muted(muted) => on_event(SpawnEvent::Muted(muted)),
            SessionEvent::Error(e) => error = Some(e),
            SessionEvent::Ended(msg) => ended = Some(msg),
            // orchestrate persists the window size and a joined host on the way past.
            SessionEvent::Window { .. } | SessionEvent::Joined(_) => {}
            SessionEvent::Exited(code) => on_event(SpawnEvent::Exited(ConnectOutcome::from_exit(
                code,
                error.take(),
                ended.take(),
                cancel.is_cancelled(),
            ))),
        }
    })
    .map_err(|e| {
        tracing::error!(error = %e, "spawning the session binary");
        pf_l10n::client::dial_session_not_started().to_string()
    })?;
    tracing::info!(host = %label, "session binary spawned");
    Ok(())
}

//! A session's library launch, settled before its display opens: the title asked for or the
//! profile's home and its prep, which [`crate::session_launch::SessionLaunch`] claims and runs.

#[cfg(target_os = "linux")]
use super::plays_seat_mode;
use super::{opens_big_picture, Agreed, SessionScope};
use anyhow::{Context, Result};
use punktfunk_core::quic::Hello;
use std::sync::atomic::Ordering;

/// The session's library launch, before the display opens: the title (the one asked for, else
/// the profile's home) and, for a title, its prep steps and their environment. A title refused
/// in the profile's view is told on `outcome`, and nothing of it runs. `hdr`: the session's
/// display is lit in HDR.
pub(super) async fn launch_title(
    hello: &Hello,
    hdr: bool,
    profile: &crate::profiles::Resolved,
    preset: Option<&crate::events::PresetRef>,
    outcome: &crate::gamelease::OutcomeTx,
) -> Result<(
    Option<crate::library::LaunchTarget>,
    Vec<crate::hooks::PrepCmd>,
    Vec<(String, String)>,
)> {
    let view = crate::library::View::session(profile);
    let target = match resolve_launch(hello.launch.as_deref(), view, outcome).await? {
        Some(t) => Some(t),
        None => home_launch(hello.launch.as_deref(), profile),
    };
    let (prep, prep_env) = match &target {
        Some(_) => launch_prep(hello, hdr, preset),
        None => Default::default(),
    };
    Ok((target, prep, prep_env))
}

/// One library lookup in the session profile's `view`: command, title, process identity. The
/// client picks an existing id, never a command. An id this host can't start, or one the view
/// holds back, is refused onto `outcome` with [`crate::library::launch_refusal`]'s reason.
/// Clients list the box's whole library, so a seat is asked for titles it never could. Blocking:
/// plugin entries ask over loopback from this async context.
async fn resolve_launch(
    launch: Option<&str>,
    view: crate::library::View,
    outcome: &crate::gamelease::OutcomeTx,
) -> Result<Option<crate::library::LaunchTarget>> {
    let Some(id) = launch else {
        return Ok(None);
    };
    let owned = id.to_string();
    let found = tokio::task::spawn_blocking(move || {
        crate::library::resolve_launch(&view, &owned)
            .ok_or_else(|| crate::library::launch_refusal(&view, &owned))
    })
    .await
    .context("resolve the session's library launch")?;
    match &found {
        Ok(t) => tracing::info!(
            launch_id = id,
            title = %t.game.title,
            command = t.command.as_deref().unwrap_or("-"),
            "resolved library launch for this session"
        ),
        Err((message, sentence)) => {
            tracing::warn!(
                launch_id = id,
                "client requested a title this host can't start — ignoring"
            );
            let _ = outcome.send(
                punktfunk_core::quic::LaunchOutcome::new(
                    punktfunk_core::quic::LaunchOutcomeKind::Refused,
                    sentence,
                )
                .worded(message, &[]),
            );
        }
    }
    Ok(found.ok())
}

/// The title [`launch_title`] starts for the asked `launch`, looked up ahead of it with no
/// refusal told. Blocking: reads the library.
#[cfg(target_os = "linux")]
pub(super) fn title_to_start(
    launch: Option<&str>,
    profile: &crate::profiles::Resolved,
) -> Option<crate::library::LaunchTarget> {
    let view = crate::library::View::session(profile);
    launch
        .and_then(|id| crate::library::resolve_launch(&view, id))
        .or_else(|| home_launch(launch, profile))
}

/// The verdict for a game a joiner asked for: the shared screen plays its first device's game.
fn shared_screen_refusal() -> punktfunk_core::quic::LaunchOutcome {
    punktfunk_core::quic::LaunchOutcome::new(
        punktfunk_core::quic::LaunchOutcomeKind::Refused,
        "Couldn't start that game — this screen is shared, and the first device to connect \
         picks the game.",
    )
    .worded("launch_shared_screen", &[])
}

/// What a bare connect opens: Steam's Game Mode on a seat in Game Mode, else Big Picture for a
/// seat profile whose home is `bigpicture`. A connect that named a title opens nothing more.
fn home_launch(
    asked: Option<&str>,
    profile: &crate::profiles::Resolved,
) -> Option<crate::library::LaunchTarget> {
    if asked.is_some() {
        return None;
    }
    #[cfg(target_os = "linux")]
    if opens_game_mode() {
        return crate::library::game_mode_launch();
    }
    if !opens_big_picture(profile) {
        return None;
    }
    #[cfg(not(windows))]
    return crate::library::big_picture_launch();
    #[cfg(windows)]
    None
}

/// A seat in Game Mode, connected to by a profile it serves.
#[cfg(target_os = "linux")]
fn opens_game_mode() -> bool {
    crate::seats::session_switch::in_game_mode() && plays_seat_mode()
}

/// The launched title's prep steps and their environment: `PF_APP_ID` and `PF_STREAM_*`, so a
/// step can set a per-mode FPS cap, and `PF_PRESET_*`, so it can tell a docked session from a
/// handheld one. Empty without a launch.
fn launch_prep(
    hello: &Hello,
    hdr: bool,
    preset: Option<&crate::events::PresetRef>,
) -> (Vec<crate::hooks::PrepCmd>, Vec<(String, String)>) {
    let Some(id) = hello.launch.as_deref() else {
        return (Vec::new(), Vec::new());
    };
    let mut env = vec![("PF_APP_ID".to_string(), id.to_string())];
    if let Some(p) = preset {
        env.push(("PF_PRESET_ID".to_string(), p.id.clone()));
        env.push(("PF_PRESET_NAME".to_string(), p.name.clone()));
    }
    env.extend(crate::hooks::prep_mode_env(
        hello.mode.width,
        hello.mode.height,
        hello.mode.refresh_hz,
        hdr,
    ));
    (crate::library::prep_for(id), env)
}

/// The library launch, before the display opens. Its prep guard, waiting row and audio
/// policy are held to the session's end. A game the join dropped, or one whose files never
/// arrived, is refused onto `outcome`. A game's exit closes the link with the app-exited code.
pub(super) async fn launch_session(
    scope: &mut SessionScope,
    agreed: &Agreed,
    controls: &crate::session_status::SessionControls,
    outcome: &crate::gamelease::OutcomeTx,
) -> Result<crate::session_launch::SessionLaunch> {
    let (conn, n) = (scope.conn().clone(), &agreed.n);
    #[cfg(test)]
    super::tests::fail_at_launch(&conn, scope.life())?;
    if n.launch_dropped {
        let _ = outcome.send(shared_screen_refusal());
    }
    let hello = &n.terms.hello;
    let hdr = n.terms.verdict.display_hdr;
    let (target, prep, prep_env) =
        launch_title(hello, hdr, &n.resolved, n.preset.as_ref(), outcome).await?;
    let titled = target.is_some();
    let ask = crate::session_launch::LaunchAsk {
        target,
        client: crate::session_status::session_client_label(
            conn.peer_fingerprint().map(hex::encode).as_deref(),
            Some(conn.remote_address().ip()),
        ),
        plane: conn.plane(),
        pads: crate::session_launch::PadsAsk::Declared(n.welcome.gamepad),
        screen: hermir::Size {
            width: n.welcome.mode.width,
            height: n.welcome.mode.height,
        },
        nests: matches!(
            n.terms.gamescope_route,
            Some(crate::vdisplay::GamescopeRoute::Spawn)
        ),
        prep,
        prep_env,
    };
    let closes = conn.clone();
    let after_exit: crate::session_launch::AfterExit = std::sync::Arc::new(move || {
        closes.close(punktfunk_core::quic::APP_EXITED_CLOSE_CODE, b"game exited");
    });
    let (life, stop) = (scope.life(), scope.life().stop_flag());
    // `block_in_place`: operator code is blocking and this is a multi-thread runtime.
    let (launch, held, declined) = tokio::task::block_in_place(|| {
        let gone = || stop.load(Ordering::Relaxed);
        crate::session_launch::SessionLaunch::prepare(ask, controls, life, &gone, after_exit)
    });
    // The title's files never arrived: stream without it, and say why.
    let titled = titled && declined.is_none();
    if let Some(refusal) = declined {
        let _ = outcome.send(refusal);
    }
    scope.hold(held);
    // The launched title's `audio.sessions`, over every session on this display. Lifted with the
    // session. A refused title has none.
    let client = launch.client().to_owned();
    scope.hold(
        (hello.launch.as_deref())
            .filter(|_| titled)
            .and_then(crate::library::audio_sessions_for)
            .map(|policy| crate::session_status::apply_audio_policy(policy, &client)),
    );
    Ok(launch)
}

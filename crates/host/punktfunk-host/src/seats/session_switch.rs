//! A Linux seat's own "Return to Gaming Mode" and "Switch to Desktop", without ending the stream.
//!
//! SteamOS and Bazzite send both through steamos-manager's `SessionManagement1` on the session
//! bus, and Steam calls it directly wherever the name exists. On a seat that service would
//! rewrite the box's own login. A seat host owns the name on the seat's bus instead; the
//! runner's `steamos-session-select` calls it too. The desktop keeps running in Game Mode, so a
//! switch only moves each of the seat's live sessions between its KWin output and a gamescope of
//! its own, in place. That gamescope outlives a disconnect, as the box's Game Mode keeps Steam.
//! The mode is kept in the config dir for the next start.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use zbus::fdo;

const NAME: &str = "com.steampowered.SteamOSManager1";
const OBJECT: &str = "/com/steampowered/SteamOSManager1";
/// The only desktop a seat runs (`seat-session`).
const DESKTOP_SESSION: &str = "plasma.desktop";

static GAME: AtomicBool = AtomicBool::new(false);

/// A live session of the seat's: told each new mode, `false` once the session is gone.
pub(crate) type Follower = Box<dyn Fn(bool) -> bool + Send>;
static FOLLOWERS: Mutex<Vec<(u64, Follower)>> = Mutex::new(Vec::new());
static NEXT_FOLLOWER: AtomicU64 = AtomicU64::new(0);

/// The input backend the runner picked for the seat's desktop, read before any session runs.
static DESKTOP_INPUT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Whether this seat is in Game Mode.
pub(crate) fn in_game_mode() -> bool {
    pf_paths::seat::role().runs_seat_session() && GAME.load(Ordering::Relaxed)
}

/// Whether the seat has a desktop to switch to: its runner pins KWin, else gamescope only.
fn has_desktop() -> bool {
    pin_names_desktop(pf_host_config::config().compositor.as_deref())
}

/// Whether the `PUNKTFUNK_COMPOSITOR` pin names KWin, in any spelling a pin takes.
fn pin_names_desktop(pin: Option<&str>) -> bool {
    use punktfunk_core::config::CompositorPref;
    pin.and_then(CompositorPref::from_name) == Some(CompositorPref::Kwin)
}

/// A session's place among the followers. Dropping it, at the session's end, leaves.
pub(crate) struct Following(u64);

impl Drop for Following {
    fn drop(&mut self) {
        FOLLOWERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.0);
    }
}

/// Live sessions follow every switch until they end. Returns the mode now: a session built in
/// the other one missed a switch in between, and catches up.
pub(crate) fn follow(follower: Follower) -> (Following, bool) {
    let id = NEXT_FOLLOWER.fetch_add(1, Ordering::Relaxed);
    let mut followers = FOLLOWERS.lock().unwrap_or_else(|e| e.into_inner());
    followers.push((id, follower));
    // Read under the lock: a switch that lands after this is told, one before it is seen here.
    (Following(id), GAME.load(Ordering::Relaxed))
}

/// The injector for `compositor` on a seat. Its desktop keeps the backend the runner picked; a
/// compositor the host starts itself takes its own.
pub(crate) fn input_backend_id(compositor: crate::vdisplay::Compositor) -> String {
    let nested = compositor.session().is_nested();
    match DESKTOP_INPUT.get().cloned().flatten() {
        Some(id) if pf_paths::seat::role().runs_seat_session() && !nested => id,
        _ => crate::vdisplay::input_backend_id(compositor).to_string(),
    }
}

/// The seat's own connect opens in the seat's mode, whatever the runner pinned. Input goes to
/// that compositor: a session before this one may have left it on the other.
pub(crate) fn connect_route() -> (
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
) {
    aim_input(in_game_mode())
}

/// Points input at the seat's gamescope or, without `game`, at its desktop. Returns that
/// compositor and its route.
fn aim_input(
    game: bool,
) -> (
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
) {
    use crate::vdisplay::{Compositor, GamescopeRoute};
    let picked = if game {
        (Compositor::Gamescope, Some(GamescopeRoute::Spawn))
    } else {
        (Compositor::Kwin, None)
    };
    crate::inject::set_backend_id(&input_backend_id(picked.0));
    picked
}

/// Whether the seat's Steam runs in the gamescope a stream left kept. A test sets
/// `tests::STEAM_IN_KEPT`.
fn steam_in_kept_gamescope() -> bool {
    #[cfg(test)]
    if tests::STEAM_IN_KEPT.load(Ordering::Relaxed) {
        return true;
    }
    crate::vdisplay::steam_in_spawned_gamescope()
}

/// Points input at the seat's compositor a VR game runs in. A VR session starts no gamescope, so
/// Game Mode takes it only while the gamescope a stream left kept has the seat's Steam, which
/// starts the game. The desktop takes it otherwise, whatever the seat's mode.
pub(crate) fn aim_vr_input() -> crate::vdisplay::Compositor {
    aim_input(steam_in_kept_gamescope()).0
}

/// Reads the saved mode and owns the name for this host's life, in a seat's own session only
/// ([`pf_paths::seat::HostRole::runs_seat_session`]). At the desk, the name and the mode are
/// the box's.
pub(crate) fn spawn() {
    if !pf_paths::seat::role().runs_seat_session() {
        return;
    }
    DESKTOP_INPUT.get_or_init(|| {
        std::env::var("PUNKTFUNK_INPUT_BACKEND")
            .ok()
            .filter(|v| !v.is_empty())
    });
    let mode_file = pf_paths::config_dir().join("seat-session");
    let saved = std::fs::read_to_string(&mode_file).unwrap_or_default();
    GAME.store(saved.trim() == "game" || !has_desktop(), Ordering::Relaxed);
    crate::vdisplay::registry::set_seat_game_mode(in_game_mode());
    let service = SessionManagement {
        mode_file,
        has_desktop: has_desktop(),
    };
    tokio::spawn(async move {
        let built = pf_portal::session_bus_builder()
            .and_then(|b| b.name(NAME))
            .and_then(|b| b.serve_at(OBJECT, service));
        match built {
            Ok(builder) => match builder.build().await {
                Ok(_conn) => {
                    tracing::info!(
                        game = in_game_mode(),
                        "seat: Game Mode and desktop switches answered on the session bus"
                    );
                    std::future::pending::<()>().await;
                }
                Err(e) => tracing::warn!(error = %e,
                    "seat: session switch not offered — Return to Gaming Mode does nothing here"),
            },
            Err(e) => tracing::warn!(error = %e, "seat: session switch not offered"),
        }
    });
}

struct SessionManagement {
    mode_file: PathBuf,
    has_desktop: bool,
}

/// Held for a whole switch: zbus answers calls at once, and a second switch's mode, save or
/// release must not land inside the first's.
static SWITCHING: Mutex<()> = Mutex::new(());

impl SessionManagement {
    /// Every switch reaches every session, so one a failed rebuild left behind catches up; a
    /// session already there ignores it. Game Mode outlives a disconnect until the switch to
    /// the desktop, which also ends the one a disconnect left running. One switch at a time.
    fn switch(&self, game: bool) -> fdo::Result<()> {
        if !game && !self.has_desktop {
            return Err(fdo::Error::Failed("this seat has no desktop".into()));
        }
        let _switching = SWITCHING.lock().unwrap_or_else(|e| e.into_inner());
        let mode = if game { "game" } else { "desktop" };
        if GAME.swap(game, Ordering::Relaxed) != game {
            if let Err(e) = std::fs::write(&self.mode_file, format!("{mode}\n")) {
                tracing::warn!(error = %e,
                    "seat: mode not saved, so the next start opens the last saved one");
            }
        }
        crate::vdisplay::registry::set_seat_game_mode(game);
        let mut followers = FOLLOWERS.lock().unwrap_or_else(|e| e.into_inner());
        followers.retain(|(_, follow)| follow(game));
        tracing::info!(mode, sessions = followers.len(), "seat: switched mode");
        drop(followers);
        if !game {
            crate::vdisplay::registry::release_seat_game_mode();
        }
        Ok(())
    }
}

/// steamos-manager's interface, as far as a seat has a meaning for it.
#[zbus::interface(name = "com.steampowered.SteamOSManager1.SessionManagement1")]
impl SessionManagement {
    fn switch_to_game_mode(&self) -> fdo::Result<()> {
        self.switch(true)
    }

    fn switch_to_desktop_mode(&self) -> fdo::Result<()> {
        self.switch(false)
    }

    fn switch_to_login_mode(&self, mode: &str) -> fdo::Result<()> {
        match mode {
            "game" => self.switch(true),
            "desktop" => self.switch(false),
            other => Err(fdo::Error::InvalidArgs(format!(
                "unknown login mode {other}"
            ))),
        }
    }

    fn switch_to_desktop_session(&self, _session: &str) -> fdo::Result<()> {
        self.switch(false)
    }

    fn valid_desktop_sessions(&self) -> Vec<String> {
        vec![DESKTOP_SESSION.into()]
    }

    fn clean_temporary_sessions(&self) {}

    /// The mode running now, which is also the one the seat starts in next.
    #[zbus(property)]
    fn default_login_mode(&self) -> String {
        if GAME.load(Ordering::Relaxed) {
            "game"
        } else {
            "desktop"
        }
        .into()
    }

    /// Accepted and dropped: a switch is what the seat remembers.
    #[zbus(property)]
    fn set_default_login_mode(&mut self, _mode: String) {}

    #[zbus(property)]
    fn default_desktop_session(&self) -> String {
        DESKTOP_SESSION.into()
    }

    #[zbus(property)]
    fn set_default_desktop_session(&mut self, _session: String) {}
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The seat's Steam runs in a kept gamescope, in a test that runs in a process of its own.
    pub(crate) static STEAM_IN_KEPT: AtomicBool = AtomicBool::new(false);

    /// The seat plays Game Mode from here on, in a test that runs in a process of its own.
    pub(crate) fn play_game_mode() {
        GAME.store(true, Ordering::Relaxed);
    }

    const IFACE: &str = "com.steampowered.SteamOSManager1.SessionManagement1";

    /// The mode and the followers are the process's: one test switches at a time.
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A seat has a desktop only for a pin that names KWin, in any spelling a pin takes.
    #[test]
    fn a_seat_has_a_desktop_only_for_a_kwin_pin() {
        let rows: &[(Option<&str>, bool)] = &[
            (None, false),
            (Some("kwin"), true),
            (Some("kde"), true),
            (Some("plasma"), true),
            (Some("KWin"), true),
            (Some(" kwin "), true),
            // wanted: a seat runs KWin or gamescope, and nothing else
            (Some("mutter"), false),
            (Some("gnome"), false),
            (Some("wlroots"), false),
            (Some("sway"), false),
            (Some("wlr"), false),
            (Some("river"), false),
            (Some("hyprland"), false),
            (Some("hypr"), false),
            (Some("niri"), false),
            (Some("biri"), false),
            (Some("umbriel"), false),
            (Some("mango"), false),
            (Some("mangowm"), false),
            (Some("mangowc"), false),
            (Some("aqueous"), false),
            (Some("gamescope"), false),
            (Some("auto"), false),
            (Some("detect"), false),
            (Some("default"), false),
            (Some("windows"), false),
            (Some("nope"), false),
        ];
        for (pin, want) in rows {
            assert_eq!(pin_names_desktop(*pin), *want, "{pin:?}");
        }
    }

    /// Two switches asked at once run one after the other: each session hears a mode while it
    /// is the mode, and the saved mode is the last one heard.
    #[test]
    fn switches_asked_at_once_run_one_after_the_other() {
        let _serial = SERIAL.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let mode_file = dir.path().join("seat-session");
        let service = std::sync::Arc::new(SessionManagement {
            mode_file: mode_file.clone(),
            has_desktop: true,
        });
        let heard = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = heard.clone();
        let (_following, _) = follow(Box::new(move |game| {
            std::thread::sleep(std::time::Duration::from_millis(2));
            log.lock()
                .unwrap()
                .push((game, GAME.load(Ordering::Relaxed)));
            true
        }));
        let switching: Vec<_> = [true, false]
            .into_iter()
            .map(|game| {
                let service = service.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        service.switch(game).unwrap();
                    }
                })
            })
            .collect();
        for thread in switching {
            thread.join().unwrap();
        }
        let heard = heard.lock().unwrap();
        assert!(heard.iter().all(|(told, now)| told == now), "{heard:?}");
        let last = if heard.last().unwrap().0 {
            "game\n"
        } else {
            "desktop\n"
        };
        assert_eq!(std::fs::read_to_string(&mode_file).unwrap(), last);
    }

    /// The names steamosctl and Steam call reach the live sessions and the saved mode.
    #[tokio::test]
    async fn steamos_session_calls_switch_the_seat() {
        let _serial = SERIAL.lock().await;
        // The desktop a fresh host starts in, whatever a test before this one left.
        GAME.store(false, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let mode_file = dir.path().join("seat-session");
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let server = zbus::connection::Builder::unix_stream(a)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(
                OBJECT,
                SessionManagement {
                    mode_file: mode_file.clone(),
                    has_desktop: true,
                },
            )
            .unwrap();
        let client = zbus::connection::Builder::unix_stream(b).p2p();
        let (_server, client) = tokio::try_join!(server.build(), client.build()).unwrap();
        let proxy = zbus::Proxy::new(&client, NAME, OBJECT, IFACE)
            .await
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (following, _) = follow(Box::new(move |game| tx.send(game).is_ok()));

        proxy.call_method("SwitchToGameMode", &()).await.unwrap();
        assert_eq!(rx.try_recv(), Ok(true));
        assert_eq!(std::fs::read_to_string(&mode_file).unwrap(), "game\n");
        let mode: String = proxy.get_property("DefaultLoginMode").await.unwrap();
        assert_eq!(mode, "game");

        // Already there: told again, so a session a failed rebuild left behind catches up.
        proxy
            .call_method("SwitchToLoginMode", &("game",))
            .await
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(true));

        proxy
            .call_method("SwitchToDesktopSession", &("plasma.desktop",))
            .await
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(false));
        assert_eq!(std::fs::read_to_string(&mode_file).unwrap(), "desktop\n");
        assert!(proxy
            .call_method("SwitchToLoginMode", &("tv",))
            .await
            .is_err());

        // A session that starts now is told the mode it missed, and leaves when it ends.
        let (late, game) = follow(Box::new(|_| true));
        assert!(!game, "the desktop, after the last switch");
        drop((late, following));
        proxy.call_method("SwitchToGameMode", &()).await.unwrap();
        assert!(rx.try_recv().is_err(), "an ended session is not told");
    }
}

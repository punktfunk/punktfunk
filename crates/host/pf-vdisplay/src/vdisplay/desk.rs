//! The picture of the desktop session a flat game runs in, while a VR session streams beside it.
//!
//! Three sources, and nothing is created for any: the running gamescope that Steam starts its
//! games in, the display the host keeps for SteamVR on a desktop without a monitor, and a monitor
//! of a desktop that has one. The gamescope keeps its mode and its input. The VR host owns the kept
//! display: once it lets go, the display goes with the last picture taken from it here, with no
//! linger. A monitor that is powered off is woken, as for a mirror session, and is never powered
//! off again here. Nothing else about it changes, and one that is turned off in the desktop's
//! settings stays off.

use crate::backend::{DisplayOwnership, VirtualDisplay, VirtualOutput};
use crate::monitors::{self, PhysicalMonitor};
use crate::toplevels::{list_all_toplevels, Toplevel};
use crate::{gamescope, mirror, registry, Compositor, DisplayKind, PortalCursorMode, Screen};
use anyhow::{Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the host looks whether the game's window is on another monitor. A game opens its
/// window seconds after its launch, or its launcher's window on another monitor first.
const FOLLOW_EVERY: Duration = Duration::from_secs(2);

/// Wakes of one monitor closer together than this are retries of one wake, for the log. A build
/// that got no picture is tried again within seconds, and a desktop's idle time is minutes.
const SAME_WAKE: Duration = Duration::from_secs(60);

/// How a session finds the monitor its flat game is on, the same for each of its [`open_desk`]s.
pub struct DeskGames {
    /// The processes of the games that Steam runs now.
    pids: fn() -> Vec<u32>,
    /// SteamVR's Steam app id. SteamVR's windows do not count as a game's windows.
    steamvr: u32,
    /// The monitor the log named last.
    logged: Mutex<Option<String>>,
    /// The monitor woken last, and when.
    woken: Mutex<Option<(String, Instant)>>,
}

impl DeskGames {
    pub fn new(pids: fn() -> Vec<u32>, steamvr: u32) -> Arc<DeskGames> {
        Arc::new(DeskGames {
            pids,
            steamvr,
            logged: Mutex::default(),
            woken: Mutex::default(),
        })
    }

    /// Whether the wake of `connector` at `now` is a new one to log, and no retry of the last
    /// ([`SAME_WAKE`]).
    fn new_wake(&self, connector: &str, now: Instant) -> bool {
        let mut woken = self.woken.lock().unwrap_or_else(|e| e.into_inner());
        let last = woken.replace((connector.to_string(), now));
        last.is_none_or(|(name, at)| name != connector || now.duration_since(at) >= SAME_WAKE)
    }

    /// Log that the room screen opens `head`, unless the last line said so: a monitor that sends
    /// no picture is opened again every few seconds.
    fn log(&self, head: &PhysicalMonitor) {
        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        if logged.as_ref() != Some(&head.connector) {
            tracing::info!(
                connector = %head.connector,
                mode = %head.mode_label(),
                "monitor for the room screen"
            );
            *logged = Some(head.connector.clone());
        }
    }
}

enum Source {
    Gamescope(gamescope::SteamSession),
    /// The display of this generation in the registry, on this compositor.
    Kept(Compositor, u64),
    Monitor(Monitors),
}

struct DeskDisplay {
    source: Source,
    last_cursor_mode: Option<PortalCursorMode>,
    /// The monitor the last create showed.
    shown: Option<String>,
    /// The monitor to show is no longer `shown`. Each create makes a new flag.
    moved: Arc<AtomicBool>,
}

/// The desk's picture as a display that a pipeline builds on, or `None` while there is none to
/// take. `kept`: the compositor and the [`VirtualOutput::pool_gen`] of the display kept for SteamVR.
/// `games` finds the game whose monitor is shown.
pub fn open_desk(
    kept: Option<(Compositor, u64)>,
    games: &Arc<DeskGames>,
) -> Option<Box<dyn VirtualDisplay>> {
    let running = gamescope::steam_session().map(Source::Gamescope);
    let source = running
        .or_else(|| kept.map(|(c, generation)| Source::Kept(c, generation)))
        .or_else(|| Monitors::of_the_desk(games).map(Source::Monitor))?;
    Some(Box::new(DeskDisplay {
        source,
        last_cursor_mode: None,
        shown: None,
        moved: Arc::default(),
    }))
}

/// The monitors of the desktop session that runs, and the game to find on them.
#[derive(Clone)]
struct Monitors {
    compositor: Compositor,
    games: Arc<DeskGames>,
}

impl Monitors {
    /// `None` with no desktop session, or none with a monitor to show.
    fn of_the_desk(games: &Arc<DeskGames>) -> Option<Monitors> {
        let compositor = crate::compositor_for_kind(crate::detect_active_session().kind)?;
        if compositor.session().is_nested() {
            return None;
        }
        let games = games.clone();
        let monitors = Monitors { compositor, games };
        choose(&monitors.heads()?, &[], &[], monitors.games.steamvr, None)?;
        Some(monitors)
    }

    /// Every monitor the compositor lists, or `None` when it does not answer. A game stream that
    /// has all of them disabled on KWin gives them back first.
    fn heads(&self) -> Option<Vec<PhysicalMonitor>> {
        let list = || {
            monitors::list(self.compositor)
                .inspect_err(|e| {
                    let compositor = self.compositor.id();
                    tracing::debug!(compositor, error = %format!("{e:#}"), "no monitor list");
                })
                .ok()
        };
        let heads = list()?;
        let on = heads.iter().any(|m| m.enabled && !m.managed);
        if !on && crate::panel_dpms::give_monitors_back() {
            return list();
        }
        Some(heads)
    }

    /// The monitor to show now ([`choose`]). `shown` is the monitor on screen now. `None` when
    /// the compositor lists none, or does not answer.
    fn pick(&self, shown: Option<&str>) -> Option<PhysicalMonitor> {
        let heads = self.heads()?;
        // GNOME's list names no head, and the first ask installs its shell extension.
        let windows = self
            .compositor
            .names_window_heads()
            .then(|| list_all_toplevels(self.compositor, &heads))
            .flatten()
            .unwrap_or_default();
        // The look for the game reads all of `/proc`.
        let game = if windows.is_empty() {
            Vec::new()
        } else {
            (self.games.pids)()
        };
        choose(&heads, &windows, &game, self.games.steamvr, shown).cloned()
    }

    /// Set `moved` once the monitor to show is not `shown`. The thread ends then, and when the
    /// display drops `moved`. No thread starts where the compositor's window list names no monitor.
    fn follow(self, shown: String, moved: &Arc<AtomicBool>) {
        if !self.compositor.names_window_heads() {
            return;
        }
        let moved = Arc::downgrade(moved);
        let look = move || loop {
            std::thread::sleep(FOLLOW_EVERY);
            let Some(moved) = moved.upgrade() else { return };
            if self
                .pick(Some(&shown))
                .is_some_and(|m| m.connector != shown)
            {
                moved.store(true, Ordering::Relaxed);
                return;
            }
        };
        let thread = std::thread::Builder::new().name("punktfunk-desk-follow".into());
        if let Err(e) = thread.spawn(look) {
            tracing::warn!(error = %e, "game's monitor not followed");
        }
    }
}

/// The monitor of `heads` whose picture the room screen shows: the one that a window of the game is
/// on, else the one it shows already (`shown`), else the primary, else the first. Never a display of
/// the host's own, or one that is turned off. One that is only powered off counts: every compositor
/// lists it as enabled. `game` is the game's processes. A window's process may be one the host
/// can't name, as with Steam in a sandbox; its class then says that Steam started it.
/// Steam starts SteamVR too, the app `steamvr`, which is no game.
/// Of several windows a full-screen one counts first, then one on `shown`, then the focused one.
fn choose<'a>(
    heads: &'a [PhysicalMonitor],
    windows: &[Toplevel],
    game: &[u32],
    steamvr: u32,
    shown: Option<&str>,
) -> Option<&'a PhysicalMonitor> {
    let lit = |m: &&PhysicalMonitor| m.enabled && !m.managed && m.width > 0 && m.height > 0;
    let named = |name: &str| heads.iter().filter(lit).find(|m| m.connector == name);
    let head_of = |is_the_games: &dyn Fn(&Toplevel) -> bool| {
        let windows = windows.iter().filter(|w| is_the_games(w));
        let on_heads = windows.filter_map(|w| Some((w, named(&w.output)?)));
        on_heads
            .max_by_key(|(w, m)| (w.fullscreen, shown == Some(m.connector.as_str()), w.focused))
            .map(|(_, m)| m)
    };
    let steams = |w: &Toplevel| {
        let app = w.app_id.strip_prefix("steam_app_");
        app.is_some_and(|id| id.parse::<u32>() != Ok(steamvr))
    };
    head_of(&|w| w.pid.is_some_and(|pid| game.contains(&pid)))
        .or_else(|| head_of(&steams))
        .or_else(|| shown.and_then(named))
        .or_else(|| heads.iter().filter(lit).find(|m| m.primary))
        .or_else(|| heads.iter().find(lit))
}

impl VirtualDisplay for DeskDisplay {
    /// Each source says under whose rules its picture is captured.
    fn kind(&self) -> DisplayKind {
        match &self.source {
            Source::Gamescope(session) => session.kind(),
            Source::Kept(compositor, _) => mirror::kind(*compositor),
            Source::Monitor(monitors) => mirror::kind(monitors.compositor),
        }
    }

    fn gives_way(&self) -> bool {
        true
    }

    fn source_moved(&self) -> bool {
        self.moved.load(Ordering::Relaxed)
    }

    fn last_portal_cursor_mode(&self) -> Option<PortalCursorMode> {
        self.last_cursor_mode
    }

    fn ownership(&self) -> DisplayOwnership {
        DisplayOwnership::External
    }

    /// Finds the source anew on each call, so a build after a lost capture takes the node of a
    /// gamescope that restarted, and a build after the game's window moved takes its monitor.
    fn create(&mut self, screen: &Screen) -> Result<VirtualOutput> {
        match &self.source {
            Source::Gamescope(session) => session.output(screen.mode()),
            Source::Kept(compositor, generation) => {
                let (out, name) = registry::hold(*generation)
                    .context("take the display kept for steamvr: it is gone")?;
                let cast = mirror::cast_output(*compositor, &name, false)?;
                self.last_cursor_mode = cast.cursor_mode;
                let mut out = registry::with_cast(out, cast.into_cast());
                // The owner's to place, resize and retire: no generation goes with the output.
                (out.reused_gen, out.pool_gen) = (None, None);
                out.ownership = DisplayOwnership::External;
                Ok(out)
            }
            Source::Monitor(monitors) => {
                let head = monitors
                    .pick(self.shown.as_deref())
                    .context("pick the monitor to show: the desktop has none")?;
                // Sends nothing to a monitor that is on.
                let woken = crate::panel_dpms::wake_head(monitors.compositor, &head.connector)
                    .with_context(|| format!("wake monitor {}", head.connector))?;
                if woken && monitors.games.new_wake(&head.connector, Instant::now()) {
                    tracing::info!(
                        connector = %head.connector,
                        "powered-off monitor woken for the room screen"
                    );
                }
                let (mut out, cursor_mode) = mirror::attach(monitors.compositor, &head, false)?;
                // Hyprland's and sway's portal is pointed at an output by its config and a
                // restart, which cuts other casts. Direct capture is the only way here.
                out.deferred_cast = None;
                self.last_cursor_mode = cursor_mode;
                monitors.games.log(&head);
                self.moved = Arc::default();
                monitors.clone().follow(head.connector.clone(), &self.moved);
                self.shown = Some(head.connector);
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(connector: &str) -> PhysicalMonitor {
        PhysicalMonitor {
            connector: connector.into(),
            description: String::new(),
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            x: 0,
            y: 0,
            scale: 1.0,
            primary: false,
            enabled: true,
            managed: false,
            extent: None,
        }
    }

    /// A window of process `pid` on `output`.
    fn window(pid: u32, output: &str) -> Toplevel {
        Toplevel {
            id: String::new(),
            title: String::new(),
            app_id: "game".into(),
            pid: Some(pid),
            focused: false,
            fullscreen: false,
            workspace: String::new(),
            output: output.into(),
        }
    }

    /// The game's window says which monitor is shown. Without one the monitor shown already stays,
    /// and before the first it is the primary. A display of the host's own, a monitor that is
    /// turned off and one with no mode are never shown. One that is powered off is.
    #[test]
    fn the_room_screen_shows_the_monitor_the_game_is_on() {
        let primary = PhysicalMonitor {
            primary: true,
            ..head("DP-2")
        };
        let off = PhysicalMonitor {
            enabled: false,
            ..primary.clone()
        };
        // As mango lists a powered-off monitor: enabled, at an unknown rate.
        let asleep = PhysicalMonitor {
            refresh_mhz: 0,
            ..primary.clone()
        };
        let dark = PhysicalMonitor {
            width: 0,
            ..primary.clone()
        };
        let ours = PhysicalMonitor {
            managed: true,
            ..head("PF-1")
        };
        let desk = [ours.clone(), head("DP-1"), primary, head("DP-3")];
        let (off, dark, ours) = ([off, head("DP-3")], [dark, head("DP-3")], [ours]);
        let asleep = [asleep, head("DP-3")];
        let (desk, two, none) = (&desk[..], &desk[..2], &desk[..0]);
        let (on, game) = (window, [41, 42]);
        let full = |output| Toplevel {
            fullscreen: true,
            ..window(42, output)
        };
        let focused = |output| Toplevel {
            focused: true,
            ..window(41, output)
        };
        let class = |app_id: &str, w: Toplevel| Toplevel {
            app_id: app_id.into(),
            ..w
        };
        let steam = |w| class("steam_app_570", w);
        // The shown monitor and the wanted one, "" for none.
        for (heads, windows, shown, want) in [
            (desk, vec![on(42, "DP-3")], "", "DP-3"),
            (desk, vec![on(42, "DP-3")], "DP-1", "DP-3"),
            // No window of the game's, or none on a monitor the room screen may show.
            (desk, vec![], "", "DP-2"),
            (desk, vec![], "DP-1", "DP-1"),
            (desk, vec![], "DP-9", "DP-2"),
            (desk, vec![on(7, "DP-3")], "", "DP-2"),
            (desk, vec![on(42, "")], "", "DP-2"),
            (desk, vec![on(42, "PF-1")], "", "DP-2"),
            // The class counts only without the process.
            (desk, vec![steam(on(7, "DP-3"))], "", "DP-3"),
            (desk, vec![steam(on(7, "DP-3")), on(41, "DP-1")], "", "DP-1"),
            // SteamVR's own window does not count as a game's window.
            (desk, vec![class("steam_app_9", on(7, "DP-3"))], "", "DP-2"),
            // A game and its launcher.
            (desk, vec![full("DP-3"), focused("DP-1")], "DP-1", "DP-3"),
            (desk, vec![on(42, "DP-3"), focused("DP-1")], "DP-3", "DP-3"),
            (desk, vec![focused("DP-3"), on(41, "DP-1")], "", "DP-3"),
            // No primary, a primary that is off, one with no signal, no monitor.
            (two, vec![], "", "DP-1"),
            (&off[..], vec![], "", "DP-3"),
            (&off[..], vec![on(42, "DP-2")], "DP-2", "DP-3"),
            (&asleep[..], vec![], "", "DP-2"),
            (&asleep[..], vec![on(42, "DP-2")], "DP-3", "DP-2"),
            (&dark[..], vec![], "", "DP-3"),
            (&ours[..], vec![on(42, "PF-1")], "PF-1", ""),
            (none, vec![], "", ""),
        ] {
            let now = Some(shown).filter(|name| !name.is_empty());
            let got = choose(heads, &windows, &game, 9, now);
            let got = got.map_or("", |m| m.connector.as_str());
            assert_eq!(got, want, "{shown:?} {windows:?}");
        }
    }

    /// A monitor that does not wake is woken again by each retry, and the log says so once. One
    /// that went back to sleep later, and another monitor, are wakes of their own.
    #[test]
    fn retries_of_one_wake_are_logged_once() {
        let games = DeskGames::new(Vec::new, 0);
        let start = Instant::now();
        let mut now = start;
        assert!(games.new_wake("DP-1", now));
        while now < start + 2 * SAME_WAKE {
            now += Duration::from_secs(20);
            assert!(!games.new_wake("DP-1", now));
        }
        assert!(games.new_wake("DP-2", now));
        assert!(games.new_wake("DP-1", now));
        assert!(games.new_wake("DP-1", now + SAME_WAKE));
    }

    /// Whatever the source, the output is no display of the host's own, and its capture gives way.
    /// The gamescope's node is captured as a gamescope's.
    #[test]
    fn a_desks_picture_is_captured_by_its_compositors_rules() {
        let steam = gamescope::SteamSession::of_the_box();
        for (source, kind) in [
            (
                Source::Gamescope(steam),
                DisplayKind::Own(Compositor::Gamescope),
            ),
            (
                Source::Kept(Compositor::Kwin, 1),
                DisplayKind::Mirror(Compositor::Kwin),
            ),
            (
                Source::Monitor(Monitors {
                    compositor: Compositor::Hyprland,
                    games: DeskGames::new(Vec::new, 0),
                }),
                DisplayKind::Mirror(Compositor::Hyprland),
            ),
        ] {
            let desk = DeskDisplay {
                source,
                last_cursor_mode: None,
                shown: None,
                moved: Arc::default(),
            };
            assert!(!desk.source_moved());
            assert_eq!(desk.kind(), kind);
            assert_eq!(desk.ownership(), DisplayOwnership::External);
            assert!(desk.gives_way());
        }
    }
}

//! The picture of the desktop session a flat game runs in, while a VR session streams beside it.
//!
//! Three sources, and nothing is created or changed for any: the running gamescope that Steam
//! starts its games in, the display the host keeps for SteamVR on a desktop without a monitor, and
//! a monitor of a desktop that has one. The gamescope keeps its mode and its input. The VR host
//! owns the kept display: once it lets go, the display goes with the last picture taken from it
//! here, with no linger. A monitor is only read: one that is powered off stays off.

use crate::backend::{DisplayOwnership, VirtualDisplay, VirtualOutput};
use crate::monitors::{self, PhysicalMonitor};
use crate::toplevels::{list_all_toplevels, Toplevel};
use crate::{gamescope, mirror, registry, Compositor, DisplayKind, PortalCursorMode, Screen};
use anyhow::{Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How often the host looks whether the game's window is on another monitor. A game opens its
/// window seconds after its launch, or its launcher's window on another monitor first.
const FOLLOW_EVERY: Duration = Duration::from_secs(2);

/// The processes of the games that Steam runs now.
pub type GamePids = Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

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
    /// The monitor to show is no longer `shown`. Each create starts a new one.
    moved: Arc<AtomicBool>,
}

/// The desk's picture as a display that a pipeline builds on, or `None` while there is none to
/// take. `kept`: the compositor and the [`VirtualOutput::pool_gen`] of the display kept for SteamVR.
/// `game` finds the game whose monitor is shown.
pub fn open_desk(
    kept: Option<(Compositor, u64)>,
    game: GamePids,
) -> Option<Box<dyn VirtualDisplay>> {
    let running = gamescope::steam_session().map(Source::Gamescope);
    let source = running
        .or_else(|| kept.map(|(c, generation)| Source::Kept(c, generation)))
        .or_else(|| Monitors::of_the_desk(game).map(Source::Monitor))?;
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
    game: GamePids,
}

impl Monitors {
    /// `None` with no desktop session, or none with a monitor to show.
    fn of_the_desk(game: GamePids) -> Option<Monitors> {
        let compositor = crate::compositor_for_kind(crate::detect_active_session().kind)?;
        if compositor.session().is_nested() {
            return None;
        }
        let heads = monitors::list(compositor).ok()?;
        choose(&heads, &[], &[], None)?;
        Some(Monitors { compositor, game })
    }

    /// The monitor to show now ([`choose`]), while `shown` is. `None` when the compositor lists
    /// none, or does not answer.
    fn pick(&self, shown: Option<&str>) -> Option<PhysicalMonitor> {
        let heads = monitors::list(self.compositor).ok()?;
        // GNOME's list names no head, and the first ask installs its shell extension.
        let windows = self
            .compositor
            .names_window_heads()
            .then(|| list_all_toplevels(self.compositor, &heads))
            .flatten()
            .unwrap_or_default();
        choose(&heads, &windows, &(self.game)(), shown).cloned()
    }

    /// Set `moved` once the monitor to show is not `shown`. The thread ends then, and when the
    /// display drops `moved`.
    fn follow(self, shown: String, moved: &Arc<AtomicBool>) {
        let moved = Arc::downgrade(moved);
        let look = move || loop {
            std::thread::sleep(FOLLOW_EVERY);
            let Some(moved) = moved.upgrade() else { return };
            if let Some(now) = self.pick(Some(&shown)).filter(|m| m.connector != shown) {
                tracing::info!(from = %shown, to = %now.connector, "room screen changes monitor");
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
/// the host's own, or one that is off. `game` is the game's processes. A window's process may be
/// one the host can't name, as with Steam in a sandbox; its class then says that Steam started it.
/// Of several windows a full-screen one counts first, then one on `shown`, then the focused one.
fn choose<'a>(
    heads: &'a [PhysicalMonitor],
    windows: &[Toplevel],
    game: &[u32],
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
    head_of(&|w| w.pid.is_some_and(|pid| game.contains(&pid)))
        .or_else(|| head_of(&|w| w.app_id.starts_with("steam_app_")))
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
                let (mut out, cursor_mode) = mirror::attach(monitors.compositor, &head, false)?;
                // Hyprland's and sway's portal is pointed at an output by its config and a
                // restart, which cuts other casts. Direct capture is the only way here.
                out.deferred_cast = None;
                self.last_cursor_mode = cursor_mode;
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
    /// and before the first it is the primary. A display of the host's own, a monitor that is off
    /// and one with no picture are never shown.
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
        let steam = |w: Toplevel| Toplevel {
            app_id: "steam_app_570".into(),
            ..w
        };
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
            // A game and its launcher.
            (desk, vec![full("DP-3"), focused("DP-1")], "DP-1", "DP-3"),
            (desk, vec![on(42, "DP-3"), focused("DP-1")], "DP-3", "DP-3"),
            (desk, vec![focused("DP-3"), on(41, "DP-1")], "", "DP-3"),
            // No primary, a primary that is off, one with no signal, no monitor.
            (two, vec![], "", "DP-1"),
            (&off[..], vec![], "", "DP-3"),
            (&dark[..], vec![], "", "DP-3"),
            (&ours[..], vec![on(42, "PF-1")], "PF-1", ""),
            (none, vec![], "", ""),
        ] {
            let now = Some(shown).filter(|name| !name.is_empty());
            let got = choose(heads, &windows, &game, now);
            let got = got.map_or("", |m| m.connector.as_str());
            assert_eq!(got, want, "{shown:?} {windows:?}");
        }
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
                    game: Arc::new(Vec::<u32>::new),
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

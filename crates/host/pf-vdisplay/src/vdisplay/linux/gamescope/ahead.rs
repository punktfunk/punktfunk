//! Game Mode taken ahead of a connect, on a box no display is connected to.
//!
//! A connect that finds the box in its own Game Mode asks that Steam to quit and starts another
//! in the host's session: about ten seconds. A box with no display shows its Game Mode to nobody,
//! so the host takes it once, when that Steam has run for ten minutes, and a connect finds the
//! host's session running.
//!
//! The session starts as the last stream left it ([`LastSession`]): an HDR device would launch
//! an SDR one again. It is then held until a display is connected, when the restore worker
//! hands the box back.
//!
//! A TV in standby reads as no display. A box that showed a display within [`DISPLAY_MEMORY`]
//! is played at, and its Game Mode stays its own.

use super::*;

/// Between two looks at the box.
const LOOK: Duration = Duration::from_secs(5);

/// How long the same Steam must run in the box's Game Mode under this host's eyes. A Steam
/// that started minutes ago still checks for updates and builds shader caches, and a quit
/// asked then takes 12 s or more, against 3 s from an idle Steam. Ten minutes is past both.
const SETTLED: Duration = Duration::from_secs(600);

/// How long the box's Steam gets to quit for the host's own start, three times a stream's
/// wait. Nobody waits on that start, and a Steam killed while it quits verifies every file at
/// its next start, which takes minutes.
pub(super) const STEAM_WAIT: Duration = Duration::from_secs(60);

/// The watch ends here. A box with no Steam in Game Mode twenty minutes after host start is on
/// its desktop, and a connect takes its Game Mode as before.
const GIVE_UP: Duration = Duration::from_secs(1800);

/// How long a display seen once keeps the box's Game Mode its own: a TV that stays off for a
/// month is not what the box is played at.
const DISPLAY_MEMORY: Duration = Duration::from_secs(30 * 24 * 3600);

/// The note of a display is rewritten this often, which is exact enough against a month.
const NOTE_EVERY: Duration = Duration::from_secs(24 * 3600);

/// Mode and range of the managed session as the last stream left it, kept across host starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LastSession {
    width: u32,
    height: u32,
    refresh_hz: u32,
    hdr: bool,
}

impl LastSession {
    /// A box no stream has used yet. Any mode does: a connect moves the session to its own.
    const FIRST: LastSession = LastSession {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        hdr: false,
    };

    fn path() -> std::path::PathBuf {
        pf_paths::state_dir().join("game-mode-session.json")
    }

    /// The kept session, or [`Self::FIRST`] when none is kept or it does not parse.
    fn load() -> LastSession {
        Self::parse(std::fs::read(Self::path()).ok().as_deref())
    }

    fn parse(bytes: Option<&[u8]>) -> LastSession {
        bytes
            .and_then(|b| serde_json::from_slice::<LastSession>(b).ok())
            .filter(|s| s.width > 0 && s.height > 0 && s.refresh_hz > 0)
            .unwrap_or(Self::FIRST)
    }

    fn mode(self) -> Mode {
        Mode {
            width: self.width,
            height: self.height,
            refresh_hz: self.refresh_hz,
            refresh_mhz: 0,
        }
    }
}

/// Write a file of the host's state, with its folder.
fn write_state(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes)
}

/// Keep the managed session as a stream's connect left it.
pub(super) fn remember_session() {
    let now = takeover().managed.as_ref().map(|s| LastSession {
        width: s.width,
        height: s.height,
        refresh_hz: s.refresh_hz,
        hdr: s.hdr,
    });
    let Some(now) = now.filter(|s| *s != LastSession::load()) else {
        return;
    };
    let path = LastSession::path();
    let written = serde_json::to_vec(&now)
        .map_err(std::io::Error::other)
        .and_then(|json| write_state(&path, &json));
    if let Err(e) = written {
        tracing::debug!(error = %e, path = %path.display(), "Game Mode session not kept");
    }
}

fn display_note() -> std::path::PathBuf {
    pf_paths::state_dir().join("game-mode-display-seen")
}

/// Note that a display is connected now. The note is the file's time.
pub(super) fn note_display() {
    let path = display_note();
    if seen_within(&path, NOTE_EVERY) {
        return;
    }
    if let Err(e) = write_state(&path, b"display\n") {
        tracing::debug!(error = %e, path = %path.display(), "connected display not noted");
    }
}

/// Whether the file at `path` was written less than `span` ago. A time ahead of the clock
/// counts as now.
fn seen_within(path: &std::path::Path, span: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|md| md.modified())
        .is_ok_and(|at| at.elapsed().map_or(true, |age| age < span))
}

/// The host's own start of the managed session, from the test that nothing holds the box to the
/// record of what the start left. Make it right after [`Launching`]: it then ends first, and a
/// connect that waited on the launch cancels the hand-back this start planned.
pub(super) struct Start(bool);

impl Start {
    /// `ahead` is false for a stream's start, which this leaves alone. The host's own start
    /// stands down once anything holds the box: launching under a stream would end it.
    pub(super) fn begin(ahead: bool) -> Result<Start> {
        ensure!(
            !ahead || !box_session_waits(),
            "take Game Mode ahead of a connect: the box is taken already"
        );
        Ok(Start(ahead))
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        if self.0 {
            settle_streamless_launch();
        }
    }
}

/// What one look at the box says to do.
#[derive(Debug, PartialEq, Eq)]
enum Look {
    Wait,
    /// A display is connected: the watch ends.
    Never,
    Take,
}

/// The box's Steam as the looks have seen it: pid and start time, and since when.
#[derive(Default)]
struct Watch(Option<((u32, u64), Instant)>);

impl Watch {
    /// `steam` is the box's own idle Steam ([`idle_box_steam`]). It counts from the look that
    /// first saw it, and a look that does not see it starts the count again.
    fn look(&mut self, display: bool, steam: Option<(u32, u64)>, now: Instant) -> Look {
        if display {
            return Look::Never;
        }
        let Some(steam) = steam else {
            self.0 = None;
            return Look::Wait;
        };
        match self.0 {
            Some((seen, since)) if seen == steam => {
                if now.duration_since(since) >= SETTLED {
                    Look::Take
                } else {
                    Look::Wait
                }
            }
            _ => {
                self.0 = Some((steam, now));
                Look::Wait
            }
        }
    }
}

/// The box's own Steam, in its Game Mode unit, with the box free to take: pid and start time.
/// `None` while the host holds the box, while Steam only updates, or while a game runs.
fn idle_box_steam() -> Option<(u32, u64)> {
    if box_session_waits() {
        return None;
    }
    let unit = match steamos_session_present() {
        true => STEAMOS_STEAM_UNIT.to_string(),
        false => running_autologin_gamescope_unit()?,
    };
    let pid = steam_pid_in_unit(&unit).filter(|&pid| !is_update_window(pid))?;
    (!steam_runs_a_game()).then_some((pid, crate::proc::start_ticks(pid)?))
}

/// Steam wraps every game it starts in `reaper SteamLaunch AppId=<id>`. A game with no stream of
/// ours is somebody's: Steam's own Remote Play reaches a box with no display too.
fn steam_runs_a_game() -> bool {
    crate::proc::own_pids().any(|(_, dir)| {
        std::fs::read(dir.join("cmdline")).is_ok_and(|args| names_steam_launch(&args))
    })
}

fn names_steam_launch(cmdline: &[u8]) -> bool {
    cmdline.split(|b| *b == 0).any(|arg| arg == b"SteamLaunch")
}

/// Take the box's Game Mode once, when a connect would take it and no display is connected.
/// Call once from `serve`, after [`restore_takeover_on_startup`]. A box without Game Mode, a
/// seat's host, or a box that showed a display lately starts no thread.
pub(crate) fn take_game_mode_ahead() {
    if !managed_session_available()
        || pf_paths::seat::role().runs_seat_session()
        || seen_within(&display_note(), DISPLAY_MEMORY)
    {
        return;
    }
    let watch = move || {
        let (started, mut watch) = (Instant::now(), Watch::default());
        while started.elapsed() < GIVE_UP {
            std::thread::sleep(LOOK);
            let display = physical_display_connected();
            let steam = (!display).then(idle_box_steam).flatten();
            match watch.look(display, steam, Instant::now()) {
                Look::Wait => {}
                Look::Never => return,
                Look::Take => {
                    take();
                    return;
                }
            }
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("punktfunk-game-mode-ahead".into())
        .spawn(watch)
    {
        tracing::warn!(error = %e, "Game Mode watch not started");
    }
}

/// Launch the managed session with no stream. [`Start`] plans its hand-back.
fn take() {
    // The route a connect to this box's Game Mode takes now. An operator's attach takes
    // nothing of the box.
    let game_mode = |c: &crate::Compositor| c.session().is_game_mode();
    let route = (crate::Compositor::all().into_iter().find(game_mode))
        .and_then(|c| crate::routing::resolve_gamescope_route(c, crate::OwnGamescope::Never));
    let Some(crate::GamescopeRoute::Managed { client }) = route else {
        return;
    };
    let last = LastSession::load();
    match create_managed_session(&client, last.mode(), last.hdr, None, None, true) {
        Ok(_) => tracing::info!(
            w = last.width,
            h = last.height,
            hz = last.refresh_hz,
            hdr = last.hdr,
            "gamescope: took Game Mode ahead of a connect (no display is connected)"
        ),
        Err(e) => tracing::info!(
            reason = %format!("{e:#}"),
            "gamescope: Game Mode not taken ahead of a connect"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The box is taken once the same idle Steam has been seen for [`SETTLED`]. A Steam that
    /// went away, or another one, starts the count again, and a display ends the watch.
    #[test]
    fn the_box_is_taken_once_its_steam_has_settled_with_no_display() {
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let (steam, other) = (Some((100, 7)), Some((200, 9)));
        let mut w = Watch::default();
        let s = SETTLED.as_secs();
        assert_eq!(w.look(false, None, at(0)), Look::Wait);
        assert_eq!(w.look(false, steam, at(5)), Look::Wait);
        assert_eq!(w.look(false, steam, at(4 + s)), Look::Wait);
        assert_eq!(w.look(false, steam, at(5 + s)), Look::Take);
        // A game started, or the host took the box: the look sees no idle Steam.
        assert_eq!(w.look(false, None, at(10 + s)), Look::Wait);
        assert_eq!(w.look(false, steam, at(15 + s)), Look::Wait);
        assert_eq!(w.look(false, steam, at(14 + 2 * s)), Look::Wait);
        // Steam started again: same pid or not, its start time differs.
        assert_eq!(w.look(false, other, at(20 + 2 * s)), Look::Wait);
        assert_eq!(w.look(false, other, at(19 + 3 * s)), Look::Wait);
        assert_eq!(w.look(false, other, at(20 + 3 * s)), Look::Take);
        assert_eq!(w.look(true, other, at(25 + 3 * s)), Look::Never);
    }

    /// A kept session that does not parse, or names no mode, reads as a box no stream has used.
    #[test]
    fn a_kept_session_that_does_not_parse_is_the_first_one() {
        let kept = LastSession {
            width: 5120,
            height: 1440,
            refresh_hz: 240,
            hdr: true,
        };
        let json = serde_json::to_vec(&kept).unwrap();
        assert_eq!(LastSession::parse(Some(&json)), kept);
        assert_eq!(kept.mode().refresh_hz, 240);
        assert_eq!(LastSession::parse(None), LastSession::FIRST);
        assert_eq!(LastSession::parse(Some(b"{")), LastSession::FIRST);
        let empty = br#"{"width":0,"height":1440,"refresh_hz":240,"hdr":true}"#;
        assert_eq!(LastSession::parse(Some(empty)), LastSession::FIRST);
    }

    /// The note of a display counts by its file's time, and a box with no note has shown none.
    #[test]
    fn a_display_is_remembered_by_the_time_of_its_note() {
        let noted = std::env::current_exe().unwrap();
        assert!(seen_within(&noted, Duration::MAX));
        assert!(!seen_within(&noted, Duration::ZERO));
        let none = std::path::Path::new("/nonexistent/game-mode-display-seen");
        assert!(!seen_within(none, Duration::MAX));
    }

    #[test]
    fn a_steam_game_is_named_by_its_reaper() {
        assert!(names_steam_launch(
            b"/home/u/.steam/ubuntu12_32/reaper\0SteamLaunch\0AppId=570\0--\0game\0"
        ));
        assert!(!names_steam_launch(b"steam\0-gamepadui\0-steamos3\0"));
        assert!(!names_steam_launch(b"echo\0NotSteamLaunch\0"));
    }
}

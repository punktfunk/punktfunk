//! How a session starts its game (`design/session-game-lifetime.md`). A plane says what only it
//! knows in a [`LaunchAsk`]; [`SessionLaunch::prepare`] claims and preps before the session's
//! display opens, and [`SessionLaunch::start`] starts the title once capture is live, on the
//! display as [`Landed`] read it, then ties the game to the session. Under it is the layer the
//! desk also runs with no session ([`crate::desk`]): [`prepare`], [`spawn`], [`lease`].

use crate::events::{Plane, PresetRef};
use crate::library::LaunchTarget;
use crate::session_status::WaitingRow;
#[cfg(not(all(test, any(target_os = "linux", target_os = "macos"))))]
use crate::vdisplay::session_left;
use punktfunk_core::quic::LaunchOutcome;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
use seen::session_left;

/// What only the plane knows of its session's launch. No `Default`: a new value stops both
/// planes' build until each says it.
pub(crate) struct LaunchAsk {
    /// `None` when nothing launches.
    pub target: Option<LaunchTarget>,
    /// Stats and lease label: native's fingerprint prefix or peer IP, GameStream's peer IP.
    pub client: String,
    pub plane: Plane,
    pub pads: PadsAsk,
    /// The stream's picture, which an emulator's render scale fills.
    pub screen: hermir::Size,
    /// The session asks for a gamescope of its own, not for the box's session.
    pub nests: bool,
    pub prep: Vec<crate::hooks::PrepCmd>,
    pub prep_env: Vec<(String, String)>,
}

/// The kind an undeclared pad starts as, and whether a pad may be another. Either way an
/// emulator's players are the pads on the session's feed.
pub(crate) enum PadsAsk {
    /// Each pad is what its client declares. With none on the feed yet, the players are the pads
    /// the device brought last time.
    Declared(punktfunk_core::config::GamepadPref),
    /// Every pad is this kind, so what the device brought last time names no player.
    #[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
    Fixed(punktfunk_core::config::GamepadPref),
}

/// What a plane does once a game's exit has ended its session.
pub(crate) type AfterExit = std::sync::Arc<dyn Fn() + Send + Sync>;

/// What the session holds until its display is gone: the download wait's `launching` row,
/// then prep's undo, dropped in that order.
pub(crate) type Held = (
    Option<crate::session_status::WaitingRow>,
    Option<crate::hooks::PrepGuard>,
);

/// One session's launch, from before its display opens to its game started on it.
pub(crate) struct SessionLaunch {
    owner: LaunchOwner,
    /// `None` when nothing launches, or when the title's files never arrived.
    target: Option<LaunchTarget>,
    claim: Option<crate::launchreg::Claim>,
    /// [`Prepared::stamp`].
    stamp: Option<f64>,
    life: crate::lifecycle::Lifecycle,
    after_exit: AfterExit,
}

impl SessionLaunch {
    /// Before the display opens ([`prepare`]); blocking. Who launches is the ask's client on
    /// `who`'s device, preset and profile. `gone` reports the session ending during a download
    /// wait. Also returns the refusal when the title's files never arrived; the launch then
    /// has no title. A game's exit ends `life` as `GameExited`, then runs `after_exit`.
    pub(crate) fn prepare(
        ask: LaunchAsk,
        who: &crate::session_status::SessionControls,
        life: &crate::lifecycle::Lifecycle,
        gone: &dyn Fn() -> bool,
        after_exit: AfterExit,
    ) -> (SessionLaunch, Held, Option<LaunchOutcome>) {
        let (kind, device) = match ask.pads {
            PadsAsk::Declared(kind) => (kind, who.fingerprint.clone()),
            PadsAsk::Fixed(kind) => (kind, None),
        };
        let owner = LaunchOwner {
            client: ask.client,
            fingerprint: who.fingerprint.clone(),
            plane: ask.plane,
            preset: who.preset.clone(),
            profile: who.profile.clone(),
            pads: Pads::Session {
                kind,
                roster: Some(who.pads.clone()),
                device,
            },
            screen: Some(ask.screen),
            nests: ask.nests,
        };
        let p = prepare(ask.target.as_ref(), &owner, &ask.prep, &ask.prep_env, gone);
        let launch = SessionLaunch {
            owner,
            target: ask.target.filter(|_| p.declined.is_none()),
            claim: p.claim,
            stamp: p.stamp,
            life: life.clone(),
            after_exit,
        };
        (launch, (p.waiting, p.prep), p.declined)
    }

    /// What a display that starts the launch with itself runs. `None` without a title.
    pub(crate) fn command(&self) -> Option<&str> {
        self.target.as_ref()?.command.as_deref()
    }

    /// Whether [`kept_range`] finds a game, asked as this session's display opens. Since the
    /// connect asked, another session can have let go of its gamescope, or the game can have quit.
    #[cfg(target_os = "linux")]
    pub(crate) fn finds_a_kept_game(
        &self,
        compositor: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
        isolation: Option<String>,
        mode: punktfunk_core::Mode,
    ) -> bool {
        let fingerprint = self.owner.fingerprint.as_deref();
        crate::vdisplay::registry::kept_compositor(compositor, route.cloned(), isolation, mode)
            .is_some_and(|kept| keeps_a_game(kept, fingerprint, self.target.as_ref()))
    }

    /// The label the launch, the lease and the stats name this session by.
    pub(crate) fn client(&self) -> &str {
        &self.owner.client
    }

    /// Once capture is live on the display `at`; once per session. Starts the title unless the
    /// claim adopted it, tells the verdict on `extras`' channel, then ties the game to the
    /// session: its exit ends the session, unless it went down with the box's session or the
    /// host keeps the stream up. A dedicated Steam title, where `extras` says so, ends on the
    /// atoms of a gamescope that runs with `--steam` instead. Nothing without a title. A title
    /// that `at` hides ([`Landed::hides`]) is refused on that channel and not started.
    pub(crate) fn start(self, at: &Landed, extras: LeaseExtras) -> Started {
        let (owner, claim) = (&self.owner, self.claim);
        #[cfg(target_os = "linux")]
        if let Some(t) = (self.target.as_ref())
            .filter(|t| at.hides(t) && claim.as_ref().is_none_or(|c| c.must_spawn()))
        {
            tracing::warn!(
                title = %t.game.title,
                plane = owner.plane.as_str(),
                "title not started: the kept gamescope shows only Steam's apps"
            );
            // A retry must start the title, not adopt a launch that never happened.
            if let Some(c) = &claim {
                c.abandon();
            }
            let told = hidden_by_steam(&t.game.title);
            let _ = extras.outcome.as_ref().map(|tx| tx.send(told));
            return None;
        }
        #[cfg(any(target_os = "linux", windows))]
        let opens = (self.target.as_ref())
            .filter(|t| t.launcher && extras.window)
            .and_then(|t| {
                crate::gamelease::LauncherWindows::before_launch(
                    #[cfg(target_os = "linux")]
                    at.compositor,
                    &t.detect,
                )
            })
            .map(crate::gamelease::WindowSource::Launcher);
        #[cfg(not(any(target_os = "linux", windows)))]
        let opens = None;
        let spawned = spawn(
            self.target.as_ref(),
            owner,
            claim.as_ref(),
            #[cfg(target_os = "linux")]
            SpawnAt {
                compositor: at.compositor,
                nested_spawn: at.nests && at.spawned_here,
                seat: at.seat.as_deref(),
                place: crate::library::Place::Stream,
                compositor_pid: at.pid,
                joined: at.joined,
            },
            #[cfg(windows)]
            &crate::library::View::here(),
        );
        let target = self.target?;
        let verdict = spawned.verdict(&target.game.title, claim.as_ref());
        let _ = extras.outcome.as_ref().map(|tx| tx.send(verdict));
        #[cfg(target_os = "linux")]
        let command = target.command.as_deref();
        // With `--steam` the session ends on gamescope's own root atoms, not on process shape:
        // Steam wraps its pre-launch work in the same `SteamLaunch AppId=` reaper the game gets,
        // so a scan can read that work's exit as the game's, seconds before the game starts.
        // Without `--steam` gamescope sets no such atom, and the scan decides.
        #[cfg(target_os = "linux")]
        let steam = (command.filter(|_| extras.steam_exit && at.nests && at.names_steam_game))
            .and_then(crate::vdisplay::steam_appid_from_launch);
        // The box session the game lands in; one in its own gamescope spawn has none.
        #[cfg(target_os = "linux")]
        let box_session = (!at.nests).then(crate::vdisplay::mark_session);
        // Two seats can play the same title and Steam's reaper looks the same in both, so
        // recognition narrows to this session's gamescope where it may.
        #[cfg(target_os = "linux")]
        let beside = (at.seat.as_deref()).is_some_and(crate::vdisplay::steam_runs_beside);
        #[cfg(target_os = "linux")]
        let scope_pid = (extras.scoped).then(|| {
            let steam = !beside && command.is_some_and(crate::vdisplay::launch_is_steam);
            crate::gamelease::scan_scope(at.nests && at.spawned_here, steam, at.pid)
        });
        #[cfg(not(target_os = "linux"))]
        let (steam, box_session, scope_pid, beside) = (None::<u32>, None, None, false);
        let (life, after_exit) = (self.life.clone(), self.after_exit);
        let end = end_on_game_exit(box_session, move || {
            tracing::info!("the launched game exited — ending the session");
            life.end(crate::events::SessionEndReason::GameExited);
            after_exit();
        });
        let on_exit: crate::gamelease::OnExit = match steam {
            Some(_) => Box::new(|| {
                tracing::info!(
                    "game lease: the launched game exited (status only — this dedicated Steam \
                     session ends on gamescope's atoms)"
                );
            }),
            None => Box::new(end.clone()),
        };
        // Gamescope names the app it shows only with `--steam`. A gamescope with a Steam beside it
        // runs without: a wait for the window would keep the client's cover over the game.
        let window = (extras.window && !beside && !target.launcher).then(|| {
            window_source(
                #[cfg(target_os = "linux")]
                at.compositor,
                #[cfg(target_os = "linux")]
                extras.head,
                #[cfg(target_os = "linux")]
                at.seat.clone(),
                target.detect.steam_appid.filter(|_| at.names_steam_game),
                target.on_window,
            )
        });
        let watch = LeaseWatch {
            nested: at.nests,
            scope_pid: scope_pid.flatten(),
            #[cfg(target_os = "linux")]
            gamescope: at.pid.filter(|_| at.nests),
            window: window.flatten().or(opens),
            outcome: extras.outcome,
        };
        let lease = lease(
            &target,
            owner,
            self.stamp,
            claim.as_ref(),
            spawned,
            watch,
            on_exit,
        );
        #[cfg(target_os = "linux")]
        if let Some(appid) = steam {
            let (stop, seat) = (self.life.stop_flag().clone(), at.seat.clone());
            let game = lease.shared();
            let spawned = std::thread::Builder::new()
                .name("pf1-steamexit".into())
                .spawn(move || {
                    if crate::vdisplay::watch_steam_game_exit(appid, seat.as_deref(), &stop) {
                        crate::gamelease::report_exit(&game);
                        end();
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "dedicated Steam exit watcher not started");
            }
        }
        // A drop without quit opens the reconnect window the next claim of this title matches.
        let (quit, fp) = (self.life.lease_quit(), owner.fingerprint.clone());
        Some(crate::gamelease::SessionGuard::new(lease, quit, fp, claim))
    }
}

/// The guard that ends a started game's lease with the session. A row that publishes the game
/// reads the guard's shared view and drops first, so it never shows beside the reconnect row.
pub(crate) type Started = Option<crate::gamelease::SessionGuard>;

/// Who launches: the lease, the launch hold and the game events name this client.
pub(in crate::game) struct LaunchOwner {
    /// Stats and lease label: a session's client label, or the desk's key.
    client: String,
    /// The launch record's key: a hex fingerprint, or the desk's key. `None` for an anonymous
    /// client, which nothing can reclaim.
    fingerprint: Option<String>,
    plane: Plane,
    preset: Option<PresetRef>,
    /// The session's profile, credited in play stats beside the title and named on the game
    /// events. On GameStream the owner's.
    profile: Option<crate::events::ProfileRef>,
    /// The pads an emulator's players are bound to.
    pads: Pads,
    /// The stream's picture, which an emulator's render scale fills. `None` at the desk, whose
    /// screen the player set the emulator up for.
    screen: Option<hermir::Size>,
    /// [`LaunchAsk::nests`]. `false` at the desk, which takes over no other device's launch.
    nests: bool,
}

impl LaunchOwner {
    /// The desk under `key`, on plane `local`: the owner `profile`, `pads` for an emulator.
    pub(in crate::game) fn desk(
        key: &str,
        profile: Option<crate::events::ProfileRef>,
        pads: Vec<hermir::PadRef>,
    ) -> LaunchOwner {
        LaunchOwner {
            client: key.into(),
            fingerprint: Some(key.into()),
            plane: Plane::Local,
            preset: None,
            profile,
            pads: Pads::Desk(pads),
            screen: None,
            nests: false,
        }
    }

    #[cfg(target_os = "linux")]
    pub(in crate::game) fn profile(&self) -> Option<&crate::events::ProfileRef> {
        self.profile.as_ref()
    }

    /// The device on the game events and the lease: `None` for the desk, whose key names none.
    fn device(&self) -> Option<String> {
        self.fingerprint
            .clone()
            .filter(|_| self.plane != Plane::Local)
    }
}

/// Whose pads an emulator's players are.
pub(crate) enum Pads {
    /// A stream's: the kind an undeclared pad starts as, the pads its input thread knows
    /// ([`crate::pad_feed::PadFeed::roster`]), and the device's fingerprint, which keys the pads
    /// it brought last time. `roster` is `None` outside a session, and `device` too where every
    /// pad of the session is a `kind`.
    Session {
        kind: punktfunk_core::config::GamepadPref,
        roster: Option<std::sync::Arc<crate::pad_feed::PadFeed>>,
        device: Option<String>,
    },
    /// The pads at the desk, in seat order, each named as SDL names it. Empty binds no players.
    Desk(Vec<hermir::PadRef>),
}

/// A claimed, prepped launch.
pub(crate) struct Prepared {
    /// This session's launch record. `None` without a target.
    pub claim: Option<crate::launchreg::Claim>,
    /// The stamp the lease adopts against: fresh for a spawn, the original launch's for an
    /// adoption, or procscan refuses the running game.
    pub stamp: Option<f64>,
    /// Undoes the prep steps in reverse on drop, panic-unwind included.
    pub prep: Option<crate::hooks::PrepGuard>,
    /// This session won't start its title: its files never arrived. The caller drops the
    /// target and sends the player this refusal; its message is empty when the session left
    /// first.
    pub declined: Option<punktfunk_core::quic::LaunchOutcome>,
    /// The `launching` row a download wait published. Held for the session; [`games`] hides
    /// it once the session lists the game itself.
    ///
    /// [`games`]: crate::session_status::games
    pub waiting: Option<crate::session_status::WaitingRow>,
}

/// The copy of title `id` that `owner`'s client, or another device of its profile, left running
/// is this session's again: it is not ended after all, and the claim adopts it. While another
/// device streams as the profile, this session gets a screen of its own and takes nothing over.
fn reclaim(owner: &LaunchOwner, id: Option<&str>) {
    let fp = owner.fingerprint.as_deref();
    crate::gamelease::readopt(fp, id);
    let alone =
        |p: &&crate::events::ProfileRef| !crate::session_status::other_device_plays_as(&p.id, fp);
    if let Some(profile) = owner.profile.as_ref().filter(alone) {
        let from = crate::launchreg::take_over(fp, id, &profile.id, owner.plane, owner.nests);
        if let Some(from) = from {
            crate::gamelease::readopt(Some(&from), id);
        }
    }
}

/// Before the display opens, so a nested gamescope that starts the game with it already
/// knows whether this session spawns: [`reclaim`] the copy a dropped session left, claim and
/// name the launch record, wait for a missing title or RetroArch core to download, run the
/// prep steps (HDR toggle, sink switch), then hold `game.launching` when this session will
/// spawn, a seat's saves crossing to the owner's plugins and back around it, and prepare an
/// emulator for `owner`'s pads. `gone` reports the session ending during either download.
/// Blocking: prep and holds run operator code, and a download takes as long as it takes.
pub(in crate::game) fn prepare(
    target: Option<&LaunchTarget>,
    owner: &LaunchOwner,
    prep: &[crate::hooks::PrepCmd],
    prep_env: &[(String, String)],
    gone: &dyn Fn() -> bool,
) -> Prepared {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    seen::prepare(target, owner, gone);
    // Before prep and spawn: a later stamp would reject the process it is meant to find.
    let fresh_stamp = crate::gamelease::launch_clock();
    let fp = owner.fingerprint.as_deref();
    let mut claim = target.map(|t| {
        let id = t.game.id.as_deref();
        reclaim(owner, id);
        let claim = crate::launchreg::claim(fp, id, t.launcher, fresh_stamp);
        let profile = owner.profile.as_ref().map(|p| p.id.as_str());
        claim.describe(&t.game, owner.plane, profile);
        claim
    });
    let stamp = claim.as_ref().map_or(fresh_stamp, |c| c.stamp());
    // Before prep: an HDR toggle must not stay applied through a download.
    let mut waiting = None;
    if let Some(t) = target.filter(|_| claim.as_ref().is_some_and(|c| c.must_spawn())) {
        match await_files(t, owner, gone).and_then(|row| need_core(t, owner, gone, row)) {
            Ok(row) => waiting = row,
            Err(refusal) => {
                // A retry must start the title, not adopt a launch that never happened.
                if let Some(c) = &claim {
                    c.abandon();
                }
                return Prepared {
                    claim: None,
                    stamp,
                    prep: None,
                    declined: Some(refusal),
                    waiting: None,
                };
            }
        }
    }
    let prep = (!prep.is_empty()).then(|| crate::hooks::run_prep(prep, prep_env));
    if let Some(t) = target.filter(|_| claim.as_ref().is_some_and(|c| c.must_spawn())) {
        crate::emulators::exchange::before_hold(t.game.id.as_deref());
        crate::holds::launching(crate::events::GameRefPayload {
            app: t.game.id.clone(),
            title: t.game.title.clone(),
            store: t.game.store.clone(),
            client: owner.client.clone(),
            fingerprint: owner.device(),
            plane: owner.plane,
            preset: owner.preset.clone(),
            profile: owner.profile.clone(),
        });
        crate::emulators::exchange::after_hold(t.game.id.as_deref());
        // After the holds: they stage the firmware this places.
        if let Some(id) = t.game.id.as_deref() {
            let held = crate::emulators::prepare_launch(id, &owner.pads, owner.screen);
            if let Some(c) = claim.as_mut() {
                c.bind(held);
            }
        }
    }
    Prepared {
        claim,
        stamp,
        prep,
        declined: None,
        waiting,
    }
}

/// The RetroArch core `t` runs in, downloaded when this host lacks it, under `row` or a
/// `launching` row of its own. `Err` is the player's refusal, without words when the session
/// left; the download goes on then.
fn need_core(
    t: &LaunchTarget,
    owner: &LaunchOwner,
    gone: &dyn Fn() -> bool,
    row: Option<WaitingRow>,
) -> Result<Option<WaitingRow>, LaunchOutcome> {
    let id = t.game.id.clone().unwrap_or_default();
    let Some(core) = crate::emulators::missing_core(&id) else {
        return Ok(row);
    };
    let row = row.unwrap_or_else(|| waiting_row(t, owner));
    let refused = punktfunk_core::quic::LaunchOutcomeKind::Refused;
    let (done, fetched) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(crate::emulators::fetch_core(&id)));
    loop {
        match fetched.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(true) => return Ok(Some(row)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            _ => break,
        }
        if gone() {
            return Err(LaunchOutcome::new(refused, ""));
        }
    }
    let title = &t.game.title;
    let sentence =
        format!("Couldn't start {title} — the RetroArch core {core} didn't download. Start it again to try once more.");
    let args = [("title", title.as_str()), ("core", core.as_str())];
    Err(LaunchOutcome::new(refused, &sentence).worded("launch_core_not_downloaded", &args))
}

/// The `launching` row clients see while `t` waits for a download.
fn waiting_row(t: &LaunchTarget, owner: &LaunchOwner) -> WaitingRow {
    crate::session_status::waiting_launch(crate::session_status::GameSnapshot {
        session_id: None,
        client: owner.client.clone(),
        app_id: t.game.id.clone(),
        title: t.game.title.clone(),
        store: t.game.store.clone(),
        plane: owner.plane,
        state: "launching",
        awaiting_window: false,
        trackable: true,
        grace_remaining_s: None,
        launched_by: owner.fingerprint.clone(),
        outcome: None,
    })
}

/// A title that isn't installed downloads now ([`crate::library::downloads::start`]). `Ok` once
/// its files are there, with the `launching` row clients saw meanwhile; `Ok(None)` when
/// nothing needed fetching. `Err` is the player's refusal, without words when the session
/// left.
fn await_files(
    t: &LaunchTarget,
    owner: &LaunchOwner,
    gone: &dyn Fn() -> bool,
) -> Result<Option<WaitingRow>, LaunchOutcome> {
    use crate::library::downloads::{self, Refusal, Waited};
    use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
    let Some(id) = t.game.id.as_deref() else {
        return Ok(None);
    };
    let Some(entry) = crate::library::entry_for_library_id(id) else {
        return Ok(None);
    };
    let missing = entry.install.as_ref().is_some_and(|i| i.missing());
    let (Some(provider), Some(external)) =
        (entry.provider.as_deref(), entry.external_id.as_deref())
    else {
        return Ok(None);
    };
    if !missing && !downloads::pending(id) {
        return Ok(None);
    }
    let title = &t.game.title;
    let by = Some(owner.client.clone());
    if let Err(r) = downloads::start(provider, id, external, title, by) {
        tracing::warn!(title = %title, refusal = ?r, "the title's download did not start");
        let refused = |text: String| LaunchOutcome::new(LaunchOutcomeKind::Refused, &text);
        return Err(match r {
            Refusal::Said(why) => refused(format!("Couldn't download {title} — {why}")).worded(
                "launch_download_refused",
                &[("title", title), ("reason", &why)],
            ),
            _ => refused(format!(
                "Couldn't download {title} — the plugin that lists it didn't answer"
            ))
            .worded("launch_download_no_answer", &[("title", title)]),
        });
    }
    let row = waiting_row(t, owner);
    tracing::info!(title = %title, "the launch waits for the title to download");
    match downloads::wait(id, gone) {
        Waited::Done => Ok(Some(row)),
        w => {
            tracing::info!(title = %title, outcome = ?w, "the launch ends without its title");
            Err(w
                .outcome(title)
                .unwrap_or_else(|| LaunchOutcome::new(LaunchOutcomeKind::Refused, "")))
        }
    }
}

/// Where a Linux launch lands: a stream's display ([`Landed`]), or the desk.
#[cfg(target_os = "linux")]
pub(in crate::game) struct SpawnAt<'a> {
    compositor: crate::vdisplay::Compositor,
    /// This acquire spawned gamescope with the launch as its primary child. A keep-alive
    /// reuse spawned nothing, so its launch goes into the live session instead.
    nested_spawn: bool,
    /// This session's compositor seat; `None` is the box's own.
    seat: Option<&'a str>,
    place: crate::library::Place,
    /// The compositor process this session spawned. The launch goes down with it. `None`
    /// where the session spawned none.
    compositor_pid: Option<u32>,
    /// This session shows another device's head, which stays on what that device chose.
    joined: bool,
}

#[cfg(target_os = "linux")]
impl SpawnAt<'static> {
    /// The box's own screen, on `compositor`'s live session.
    pub(in crate::game) fn desk(compositor: crate::vdisplay::Compositor) -> Self {
        SpawnAt {
            compositor,
            nested_spawn: false,
            seat: None,
            place: crate::library::Place::Desk,
            compositor_pid: None,
            joined: false,
        }
    }
}

/// What the gamescope a disconnect left running for this session is lit in, `true` for HDR,
/// while a game that outlives this session's launch runs in it. The session then takes that
/// display as it runs: a gamescope lit otherwise, or one the launch needs in place of it, is a
/// new one, which ends every game in the old.
/// `None` where none is kept for it, or no such game runs there. `starts` is the title the
/// client `fingerprint` launches now. Blocking: reads `/proc` and the library.
#[cfg(target_os = "linux")]
pub(crate) fn kept_range(
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
    isolation: Option<String>,
    mode: punktfunk_core::Mode,
    fingerprint: Option<&str>,
    starts: impl FnOnce() -> Option<LaunchTarget>,
) -> Option<bool> {
    let route = route.cloned();
    let kept = crate::vdisplay::registry::kept_compositor(compositor, route, isolation, mode)?;
    let plays = keeps_a_game(kept, fingerprint, starts().as_ref());
    tracing::info!(
        hdr = kept.hdr,
        plays,
        "a gamescope is kept for this session"
    );
    plays.then_some(kept.hdr)
}

/// Whether a game runs in `kept` that starting `starts` leaves alone. A game [`spawn`] ends for
/// the title does not count, nor does a Steam reaper around it, nor the app `kept` was started
/// around when it is that game.
#[cfg(target_os = "linux")]
fn keeps_a_game(
    kept: crate::vdisplay::registry::KeptCompositor,
    fingerprint: Option<&str>,
    starts: Option<&LaunchTarget>,
) -> bool {
    let ends = starts
        .map(|t| (t.game.id.as_deref(), t.launcher))
        .filter(|&(id, launcher)| !crate::launchreg::adopts(fingerprint, id, launcher))
        .map(|(id, _)| crate::gamelease::others_a_launch_ends(fingerprint, id))
        .unwrap_or_default();
    let ended: Vec<_> = (ends.iter())
        .flat_map(|e| crate::procscan::tree(&e.procs))
        .collect();
    let app_ends =
        |pid| crate::launchreg::ends_in(pid) || !crate::procscan::under(&ended, pid).is_empty();
    kept.ends_with_app && !kept.pid.is_some_and(app_ends)
        || crate::launchreg::runs_in(kept.pid, &ends)
        || crate::procscan::steam_game_runs(kept.pid, &ended)
}

/// Whether a game runs in the compositor process `pid`: one this host launched there, or one
/// Steam started. For the display pool ([`crate::vdisplay::GameHooks::runs_in`]).
#[cfg(target_os = "linux")]
pub(crate) fn game_runs_in(pid: u32) -> bool {
    crate::launchreg::plays_in(pid) || crate::procscan::steam_game_runs(Some(pid), &[])
}

/// Where a session's display came up, read off that display once it is open.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux nests"))]
pub(crate) struct Landed {
    /// The compositor the plane resolved for the display, not the display's own kind.
    compositor: crate::vdisplay::Compositor,
    /// The launch goes into a gamescope of the session's own, not into the box's session.
    nests: bool,
    /// This display's acquire spawned that gamescope with the launch as its child.
    spawned_here: bool,
    /// The display's gamescope seat and process, from the display pool. `None` outside it.
    seat: Option<String>,
    pid: Option<u32>,
    /// The display's gamescope names the Steam game in focus. Only one that runs with `--steam`
    /// does. `true` outside the display pool.
    names_steam_game: bool,
    /// The session asked to show another device's head. Asked, as some backends keep no record.
    joined: bool,
}

impl Landed {
    /// `vd` as the plane opened it on `compositor` and `route`, in the pool under `pool_gen`.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub(crate) fn of(
        vd: &dyn crate::vdisplay::VirtualDisplay,
        compositor: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
        pool_gen: Option<u64>,
        joined: bool,
    ) -> Landed {
        #[cfg(target_os = "linux")]
        let (nests, seat, pid) = (
            crate::vdisplay::launch_is_nested(compositor, route),
            pool_gen.and_then(crate::vdisplay::registry::seat_for),
            pool_gen.and_then(crate::vdisplay::registry::compositor_pid_for),
        );
        #[cfg(target_os = "linux")]
        let names_steam_game = pool_gen.is_none_or(crate::vdisplay::registry::steam_mode_for);
        #[cfg(not(target_os = "linux"))]
        let (nests, seat, pid, names_steam_game) = (false, None, None, true);
        Landed {
            compositor,
            nests,
            spawned_here: vd.nested_launch_started(),
            seat,
            pid,
            names_steam_game,
            joined,
        }
    }

    /// Whether the title `t` would play unseen on this display. A gamescope that this host
    /// spawned with `--steam` shows only the apps that Steam lists. The display pool keeps one
    /// while a Steam game runs in it, and a session that returns joins it as it runs. A
    /// gamescope spawned around `t` already runs it.
    #[cfg(target_os = "linux")]
    fn hides(&self, t: &LaunchTarget) -> bool {
        use crate::vdisplay::AppKind;
        let other = |cmd| AppKind::of(cmd) == AppKind::Other;
        let kept_for_steam = self.pid.is_some() && self.names_steam_game && !self.spawned_here;
        kept_for_steam && t.command.as_deref().is_some_and(other)
    }
}

/// What the player is told when [`Landed::hides`] stops the start of `title`.
#[cfg(target_os = "linux")]
fn hidden_by_steam(title: &str) -> punktfunk_core::quic::LaunchOutcome {
    use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
    let text = format!(
        "Couldn't start {title} — a Steam game is still running on this screen. Quit the Steam \
         game, then start this one again."
    );
    LaunchOutcome::new(LaunchOutcomeKind::Refused, &text)
        .worded("launch_steam_game_running", &[("title", title)])
}

/// Where a lease looks for the game's window, as the compositor's row says: its own window
/// list, staged on the streamed `head` when there is one; the focused-app atom for a Steam
/// title (gamescope); or the Windows desktop, raising the window when `on_window` asks. `None`
/// when the atom has no Steam title to name. A session's launch and the Linux desk ask here.
pub(in crate::game) fn window_source(
    #[cfg(target_os = "linux")] compositor: crate::vdisplay::Compositor,
    #[cfg(target_os = "linux")] head: Option<crate::session_status::StreamedHead>,
    #[cfg(target_os = "linux")] seat: Option<String>,
    steam_appid: Option<u32>,
    on_window: crate::library::OnWindow,
) -> Option<crate::gamelease::WindowSource> {
    #[cfg(target_os = "linux")]
    {
        use crate::gamelease::WindowSource;
        use crate::vdisplay::WindowList;
        match compositor.windows() {
            WindowList::Toplevels { .. } => Some(WindowSource::Toplevels {
                compositor,
                stage: head.map(|head| crate::gamelease::WindowStage { head, on_window }),
            }),
            WindowList::FocusAtom => {
                steam_appid.map(|appid| WindowSource::Gamescope { seat, appid })
            }
            WindowList::None => None,
        }
    }
    #[cfg(windows)]
    {
        let _ = steam_appid;
        Some(crate::gamelease::WindowSource::Desktop {
            raise: on_window.wants_focus(),
        })
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (steam_appid, on_window);
        None
    }
}

/// What [`spawn`] started.
#[derive(Default)]
pub(crate) struct Spawned {
    /// This session started the title (nested counts); `false` for an adoption or a failure.
    pub now: bool,
    /// When the title started: stamped as the start returns, before the launch's synced
    /// write. `None` when `now` is `false`.
    pub started_at: Option<std::time::Instant>,
    /// Why the start failed, where the player can be told more than that nothing ran.
    pub why: Option<StartFailure>,
    /// Windows pid for the lease. `None` when nothing spawned, or the spawn only forwards.
    pub pid: Option<u32>,
    /// The launch child and whether it leads its process group: the liveness signal and the
    /// termination ladder's handle.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub child: Option<(std::process::Child, bool)>,
    /// Workspace this launch owns on the streamed head; the lease releases it.
    #[cfg(target_os = "linux")]
    pub workspace: Option<crate::vdisplay::WorkspaceClaim>,
}

/// The message id of a failed start, and its English with `{title}` for the game's title.
pub(crate) type StartFailure = (&'static str, &'static str);

/// What the player is told for the Win32 error a program's start failed with. `None` for one
/// that has no sentence of its own.
#[cfg(any(windows, test))]
fn start_failure(win32: u32) -> Option<StartFailure> {
    Some(match win32 {
        // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND
        2 | 3 => (
            "launch_command_missing",
            "Couldn't start {title} — the host can't find its launch command",
        ),
        // ERROR_ACCESS_DENIED
        5 => (
            "launch_account_cant_open",
            "Couldn't start {title} — this account isn't allowed to open its files",
        ),
        // ERROR_ELEVATION_REQUIRED
        740 => (
            "launch_needs_administrator",
            "Couldn't start {title} — it needs administrator rights, which this account doesn't \
             have",
        ),
        _ => return None,
    })
}

/// [`start_failure`] of the error `launch_title` ended with.
#[cfg(windows)]
fn failure_of(error: &anyhow::Error) -> Option<StartFailure> {
    if error.is::<crate::library::SeatSteamMissing>() {
        return Some((
            "launch_seat_steam_missing",
            "Couldn't start {title} — this desktop doesn't have its own copy of Steam yet",
        ));
    }
    start_failure(crate::interactive::win32_error(error)?)
}

impl Spawned {
    /// [`launch_verdict`] for this start, with the reason it failed where there is one.
    pub(in crate::game) fn verdict(
        &self,
        title: &str,
        claim: Option<&crate::launchreg::Claim>,
    ) -> punktfunk_core::quic::LaunchOutcome {
        use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
        let Some((id, english)) = self.why else {
            return launch_verdict(title, claim, self.now);
        };
        let text = english.replace("{title}", title);
        LaunchOutcome::new(LaunchOutcomeKind::Refused, &text).worded(id, &[("title", title)])
    }
}

/// Once capture is live: end this client's other games, start the title unless the claim
/// adopted a running copy, then settle the claim with the compositor the launch runs in. Once
/// per launch; a rebuild never re-spawns. With no title, a client whose launch still runs gets
/// that launch's workspace back, as an adoption does. Windows looks a library title up again in
/// `view`. The start's instant is taken as the start returns, ahead of the launch's synced
/// write, so the lease counts the launcher window from the start and not from its own open.
pub(in crate::game) fn spawn(
    target: Option<&LaunchTarget>,
    owner: &LaunchOwner,
    claim: Option<&crate::launchreg::Claim>,
    #[cfg(target_os = "linux")] at: SpawnAt<'_>,
    #[cfg(windows)] view: &crate::library::View,
) -> Spawned {
    #[allow(unused_mut)]
    let mut out = Spawned::default();
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    seen::spawn(
        target,
        #[cfg(target_os = "linux")]
        &at,
    );
    let Some(t) = target else {
        // No lease holds this claim, so nothing puts the head back at the end: the workspace
        // stays the launch's, and a per-session head goes with the session.
        #[cfg(target_os = "linux")]
        if at.place == crate::library::Place::Stream && !at.joined {
            if let Some(ws) = crate::launchreg::running_workspace(owner.fingerprint.as_deref()) {
                crate::library::adopt_launch_workspace(at.compositor, ws);
            }
        }
        return out;
    };
    let adopt = claim.is_some_and(|c| !c.must_spawn());
    if adopt {
        tracing::info!(
            title = %t.game.title,
            plane = owner.plane.as_str(),
            "this client's copy of this title is already running from an earlier session — not \
             starting a second one"
        );
    } else {
        crate::gamelease::end_others_for_new_launch(
            owner.fingerprint.as_deref(),
            t.game.id.as_deref(),
        );
    }
    // Windows has no nest: a library title launches by id, an `apps.json` command as itself.
    #[cfg(target_os = "windows")]
    if !adopt {
        let launched = match (t.game.id.as_deref(), t.command.as_deref()) {
            (Some(id), _) => crate::library::launch_title(view, id).map(Some),
            (None, Some(cmd)) => crate::library::launch_gamestream_command(cmd).map(Some),
            (None, None) => Ok(None),
        };
        match launched {
            Ok(l) => {
                out.started_at = Some(std::time::Instant::now());
                out.pid = l.and_then(|l| l.tracked_pid());
                out.now = true;
            }
            Err(e) => {
                out.why = failure_of(&e);
                tracing::warn!(
                    title = %t.game.title,
                    plane = owner.plane.as_str(),
                    error = %format!("{e:#}"),
                    "requested title not launched"
                );
            }
        }
    }
    // macOS starts the command on the logged-in desktop; `open` hands a link or a bundle over.
    #[cfg(target_os = "macos")]
    if let Some(cmd) = t.command.as_deref().filter(|_| !adopt) {
        match crate::library::launch_mac_command(cmd) {
            Ok(child) => {
                out.started_at = Some(std::time::Instant::now());
                out.now = true;
                out.child = Some((child, true));
            }
            Err(e) => tracing::warn!(
                command = %cmd,
                plane = owner.plane.as_str(),
                error = %format!("{e:#}"),
                "requested title not launched"
            ),
        }
    }
    #[cfg(target_os = "linux")]
    match t.command.as_deref() {
        // The claim belongs to the launch, not to us: go back to the game's workspace rather
        // than opening an empty one beside it.
        Some(cmd) if adopt => {
            out.workspace = claim
                .and_then(|c| c.workspace())
                .and_then(|ws| crate::library::adopt_launch_workspace(at.compositor, ws));
            // Several games can run in one gamescope, and it shows the last one started.
            if at.compositor.session().is_nested() {
                let shown = crate::vdisplay::gamescope_show_running_game(cmd, at.seat);
                tracing::info!(title = %t.game.title, shown, "running title asked onto the screen");
            }
        }
        Some(cmd) if at.nested_spawn => {
            tracing::info!(command = %cmd, "launch nested into the per-session gamescope");
            // Gamescope started the title before this call, so this instant is later than that.
            out.started_at = Some(std::time::Instant::now());
            out.now = true;
        }
        Some(cmd) => match crate::library::launch_session_command(
            at.compositor,
            cmd,
            at.seat,
            t.own_workspace,
            at.place,
        ) {
            Ok(mut spawned) => {
                out.started_at = Some(std::time::Instant::now());
                out.now = true;
                out.workspace = spawned.workspace.take();
                if spawned.steam_forwarder || crate::library::hands_link_to_launcher(cmd, &t.detect)
                {
                    // Reaped here, never leased: it may be the launcher itself.
                    let mut child = spawned.child;
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                } else {
                    out.child = Some((spawned.child, spawned.group_leader));
                }
            }
            Err(e) => tracing::warn!(
                command = %cmd,
                plane = owner.plane.as_str(),
                error = %format!("{e:#}"),
                "requested title not launched into the session"
            ),
        },
        None => {}
    }
    if let Some(c) = claim {
        // A new gamescope runs the title even when the claim adopted it. The record moves there
        // once the old one is gone: a copy that still runs keeps its screen by that record.
        #[cfg(target_os = "linux")]
        if out.now
            || at.nested_spawn && (c.procs()).is_some_and(|p| crate::launchreg::lost_compositor(&p))
        {
            if let Some(p) = at.compositor_pid.and_then(crate::procscan::resolve) {
                // Gamescope ends with the app it was started around. Steam outlives its games.
                let own = |cmd: &str| at.nested_spawn && !crate::vdisplay::launch_is_steam(cmd);
                c.nested_in(p, t.command.as_deref().is_some_and(own));
            }
        }
        if out.now {
            c.launched();
            if let Some(id) = c.credits() {
                crate::library::record_launch(id, owner.profile.as_ref().map(|p| p.id.as_str()));
            }
        } else if c.must_spawn() {
            c.abandon();
        }
        // On the record, not on the session: the next reconnect focuses it.
        #[cfg(target_os = "linux")]
        if let Some(ws) = out.workspace.as_ref() {
            c.placed(ws.id());
        }
    }
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    seen::spawned(out.now, out.child.is_some());
    out
}

/// What a plane switches on for its session's lease. `head` and `outcome` need a streamed head
/// and a control channel of the plane's own.
#[derive(Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux scopes"))]
pub(crate) struct LeaseExtras {
    /// The client's launch channel: the launch verdict, then what the lease's watcher finds.
    pub outcome: Option<crate::gamelease::OutcomeTx>,
    /// Watch the game's window; on Linux the window stage places it on `head`.
    pub window: bool,
    /// Where capture published the stream, read before the launch starts.
    #[cfg(target_os = "linux")]
    pub head: Option<crate::session_status::StreamedHead>,
    /// Recognize the game only under this session's gamescope ([`crate::gamelease::scan_scope`]).
    pub scoped: bool,
    /// A dedicated Steam title in this session's gamescope ends on gamescope's atoms, where it
    /// sets them.
    pub steam_exit: bool,
}

/// How a lease watches its game.
#[derive(Default)]
pub(in crate::game) struct LeaseWatch {
    /// A bare-spawn gamescope owns the game.
    pub nested: bool,
    pub scope_pid: Option<u32>,
    #[cfg(target_os = "linux")]
    pub gamescope: Option<u32>,
    pub window: Option<crate::gamelease::WindowSource>,
    pub outcome: Option<crate::gamelease::OutcomeTx>,
}

/// Open the game lease for what [`spawn`] started, adopting against [`Prepared::stamp`], under
/// `owner`'s device. The lease counts the launch from [`Spawned::started_at`]. `on_exit` fires
/// once the game was seen running and is gone.
pub(in crate::game) fn lease(
    target: &LaunchTarget,
    owner: &LaunchOwner,
    stamp: Option<f64>,
    claim: Option<&crate::launchreg::Claim>,
    spawned: Spawned,
    extras: LeaseWatch,
    on_exit: crate::gamelease::OnExit,
) -> crate::gamelease::GameLease {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    let on_exit = seen::lease(&extras, stamp, on_exit);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let child = spawned.child;
    #[cfg(windows)]
    let child = None;
    crate::gamelease::open(
        crate::gamelease::LeaseRequest {
            game: target.game.clone(),
            client: owner.client.clone(),
            fingerprint: owner.device(),
            preset: owner.preset.clone(),
            plane: owner.plane,
            profile: owner.profile.clone(),
            spec: target.detect.clone(),
            nested: extras.nested,
            scope_pid: extras.scope_pid,
            #[cfg(target_os = "linux")]
            gamescope: extras.gamescope,
            launcher: target.launcher,
            child,
            spawned: spawned.pid,
            started_at: spawned.started_at,
            launch_stamp: stamp,
            // An adoption keeps the original launch's slot across the handover.
            procs: claim.and_then(|c| c.procs()),
            bindings: claim.and_then(|c| c.bindings()),
            #[cfg(target_os = "linux")]
            workspace: spawned.workspace,
            window: extras.window,
            outcome: extras.outcome,
        },
        on_exit,
    )
}

/// `end`, unless the operator turned off ending the session when the game exits. Read at
/// fire time so a mid-session flip takes effect; the lease keeps running either way.
/// `box_session` is the box session the game was launched into, `None` for a game in its own
/// gamescope: a game that goes down with that session, on a Game Mode ↔ desktop switch, is not
/// the player quitting, and the stream follows the switch.
fn end_on_game_exit<F>(
    box_session: Option<crate::vdisplay::SessionMark>,
    end: F,
) -> impl Fn() + Clone + Send + Sync + 'static
where
    F: Fn() + Clone + Send + Sync + 'static,
{
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    seen::exit_rule(box_session.is_some());
    move || {
        if !crate::session_settings::get().session_on_game_exit {
            tracing::info!(
                "the launched game exited, but ending the session on game exit is off — \
                 leaving the stream up"
            );
            return;
        }
        if box_session.is_some_and(session_left) {
            tracing::info!(
                "the launched game went down with the session it ran in — the stream follows \
                 the switch"
            );
            return;
        }
        end();
    }
}

/// What a launch came to, in the client's words: whether it spawned, else what the claim adopted
/// against. `Spawned` says nothing — the player asked for a game and is about to get one.
pub(crate) fn launch_verdict(
    title: &str,
    claim: Option<&crate::launchreg::Claim>,
    spawned: bool,
) -> punktfunk_core::quic::LaunchOutcome {
    use crate::launchreg::Liveness;
    use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind as Kind};
    if spawned {
        return LaunchOutcome::new(Kind::Spawned, "");
    }
    let (kind, id, text) = match claim.and_then(|c| c.adopted()) {
        Some(Liveness::Running) => (
            Kind::Adopted,
            "launch_adopted",
            format!(
                "{title} was already running from an earlier stream, so it wasn't started a \
                 second time."
            ),
        ),
        // Adopted on the in-flight window: the host reused a launch it cannot see.
        Some(_) => (
            Kind::AdoptedUnknown,
            "launch_adopted_unknown",
            format!(
                "{title} was started a moment ago, so it wasn't started a second time. If it \
                 doesn't open, start it again."
            ),
        ),
        None => (
            Kind::Refused,
            "launch_nothing_to_run",
            format!("Couldn't start {title} — this host had nothing to run for it"),
        ),
    };
    LaunchOutcome::new(kind, &text).worded(id, &[("title", title)])
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::gamelease::{GameRef, GameState, LeaseKind, EXIT_CONFIRM, SHIM_WINDOW, SLOW_DISK};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A start that failed for a reason the player can act on names it; any other says that
    /// nothing ran.
    #[test]
    fn a_failed_start_tells_the_player_why() {
        let told = |win32| {
            let why = start_failure(win32);
            let said = Spawned {
                why,
                ..Spawned::default()
            }
            .verdict("Quail", None);
            assert!(said.message.starts_with("Couldn't start Quail — "));
            said.message_id
        };
        assert_eq!(told(740), "launch_needs_administrator");
        assert_eq!(told(5), "launch_account_cant_open");
        assert_eq!(told(2), "launch_command_missing");
        assert_eq!(told(1), "launch_nothing_to_run");
    }

    /// A title with nothing to recognize it by: the pid the host starts is the only signal.
    fn target(id: &str) -> LaunchTarget {
        LaunchTarget {
            game: GameRef {
                id: Some(id.into()),
                store: Some("custom".into()),
                title: format!("Test Title {id}"),
            },
            launcher: false,
            detect: crate::library::DetectSpec::default(),
            command: None,
            own_workspace: false,
            on_window: crate::library::OnWindow::default(),
        }
    }

    fn owner(fingerprint: &str) -> LaunchOwner {
        LaunchOwner {
            client: "test".into(),
            fingerprint: Some(fingerprint.into()),
            plane: Plane::Native,
            preset: None,
            profile: None,
            pads: Pads::Session {
                kind: punktfunk_core::config::GamepadPref::default(),
                roster: None,
                device: None,
            },
            screen: None,
            nests: false,
        }
    }

    /// A relaunch the claim adopts, in a new gamescope: the record follows the title there, but
    /// not away from a gamescope that is still up.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adopted_launch_plays_in_the_gamescope_it_got() {
        // A launch is counted in the config dir.
        let _config = crate::identity::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let sleeps = || {
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("a process of its own")
        };
        let (mut old, mut fresh) = (sleeps(), sleeps());
        let (fp, id) = ("fp-moved", "custom:moved");
        let game = crate::procscan::resolve(old.id()).expect("the old gamescope");
        let first = crate::launchreg::claim(Some(fp), Some(id), false, None);
        first.nested_in(game, true);
        first.launched();
        first.procs().expect("a record").lock().unwrap().push(game);
        drop(first);
        let claim = crate::launchreg::claim(Some(fp), Some(id), false, None);
        assert!(!claim.must_spawn(), "adopted");
        let mut title = target(id);
        title.command = Some("sleep 60".into());
        let start = || {
            let mut at = SpawnAt::desk(crate::vdisplay::Compositor::Gamescope);
            (at.nested_spawn, at.compositor_pid) = (true, Some(fresh.id()));
            let _ = spawn(Some(&title), &owner(fp), Some(&claim), at);
        };
        start();
        assert!(crate::launchreg::plays_in(old.id()), "it still runs there");
        assert!(!crate::launchreg::plays_in(fresh.id()));
        let _ = old.kill();
        let _ = old.wait();
        start();
        assert!(
            crate::launchreg::plays_in(fresh.id()),
            "the old one is gone"
        );
        claim.abandon();

        let claim = crate::launchreg::claim(Some(fp), Some(id), false, None);
        title.command = Some("steam steam://rungameid/570".into());
        let mut at = SpawnAt::desk(crate::vdisplay::Compositor::Gamescope);
        (at.nested_spawn, at.compositor_pid) = (true, Some(fresh.id()));
        let _ = spawn(Some(&title), &owner(fp), Some(&claim), at);
        assert!(
            !crate::launchreg::plays_in(fresh.id()),
            "Steam with no game yet"
        );
        claim.abandon();
        let _ = fresh.kill();
        let _ = fresh.wait();
    }

    /// A device opens the title another one left running. It gets that copy, whose pending end is
    /// called off, exactly when it gets the screen the copy runs on: one its own profile left,
    /// with nobody on it. Any other launch starts the title.
    #[test]
    fn a_title_left_by_another_device_of_the_profile_is_adopted() {
        let _registry = crate::session_status::tests::registry_lock();
        let _config = crate::identity::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let play_as = |fp: &str, profile: &str, plane| LaunchOwner {
            plane,
            profile: Some(crate::events::ProfileRef {
                id: profile.into(),
                display_name: profile.into(),
            }),
            ..owner(fp)
        };
        let (native, web) = (Plane::Native, Plane::Web);
        #[derive(Clone, Copy, PartialEq)]
        enum Left {
            OnItsScreen,
            OnTheDesktop,
            OnTheDesktopOfANest,
            StillStreamed,
            BesideAStream,
        }
        use Left::*;
        for (id, profile, plane, left, adopts) in [
            ("custom:left-same", "ann", native, OnItsScreen, true),
            ("custom:left-browser", "ann", web, OnItsScreen, true),
            ("custom:left-other", "ben", native, OnItsScreen, false),
            (
                "custom:left-moonlight",
                "ann",
                Plane::Gamestream,
                OnItsScreen,
                false,
            ),
            ("custom:left-desktop", "ann", native, OnTheDesktop, true),
            (
                "custom:left-nest",
                "ann",
                native,
                OnTheDesktopOfANest,
                false,
            ),
            ("custom:left-held", "ann", native, StillStreamed, false),
            ("custom:left-beside", "ann", native, BesideAStream, false),
        ] {
            let mut game = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn the fake game");
            let up = crate::procscan::resolve(game.id()).expect("the fake game is up");
            let (title, first) = (target(id), play_as("fp-handheld-1", "ann", native));
            let start = |owner| prepare(Some(&title), owner, &[], &[], &|| false).claim;
            let claim = start(&first).expect("a claim");
            assert!(claim.must_spawn(), "{id}: started once");
            if !matches!(left, OnTheDesktop | OnTheDesktopOfANest) {
                claim.nested_in(up, true);
            }
            claim.launched();
            claim.procs().expect("a record").lock().unwrap().push(up);
            let spawned = Spawned {
                now: true,
                pid: Some(game.id()),
                ..Spawned::default()
            };
            let watch = LeaseWatch::default();
            let end = Box::new(|| {});
            let lease = lease(&title, &first, None, Some(&claim), spawned, watch, end);
            crate::gamelease::arm_grace(
                lease.shared(),
                first.fingerprint.clone(),
                Duration::from_secs(600),
            );
            let held = (left == StillStreamed).then_some(claim);
            let _beside = (left == BesideAStream).then(|| {
                let mut row = crate::session_status::Registration::fake("fp-handheld-3");
                row.controls.fingerprint = Some("fp-handheld-3".into());
                row.controls.profile = first.profile.clone();
                crate::session_status::register(row)
            });

            let next = start(&LaunchOwner {
                nests: left == OnTheDesktopOfANest,
                ..play_as("fp-handheld-2", profile, plane)
            })
            .expect("a claim");
            assert_eq!(!next.must_spawn(), adopts, "{id}");
            let ends = (crate::gamelease::pending_snapshot().iter())
                .any(|(l, _)| l.game.id.as_deref() == Some(id));
            assert_eq!(ends, !adopts, "{id}: the game's pending end");

            // The registries are process-wide: leave them as they were.
            crate::gamelease::readopt(Some("fp-handheld-1"), Some(id));
            next.abandon();
            drop(held);
            crate::launchreg::claim(Some("fp-handheld-1"), Some(id), false, None).abandon();
            let _ = game.kill();
            let _ = game.wait();
        }
    }

    /// A client starts another title while its game A runs in the kept gamescope. Set to end A,
    /// the launch leaves the display free to be lit anew, Steam's reaper around A and A as the
    /// gamescope's own app included. Any game the launch leaves alone still holds the display.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_game_the_launch_ends_does_not_hold_the_kept_display() {
        use crate::session_settings::{GameOnNewLaunch, SessionSettings};
        let name = "a_game_the_launch_ends_does_not_hold_the_kept_display";
        if !launch_rows::in_scratch_child(module_path!(), name) {
            return;
        }
        let end_others = |on| {
            crate::session_settings::store()
                .set(SessionSettings {
                    game_on_new_launch: on,
                    ..SessionSettings::default()
                })
                .expect("the settings are stored");
        };
        // A fake gamescope, and a Steam reaper with its game for each `appid` in it.
        let gamescope = |appids: &[u32]| {
            let games: String = (appids.iter())
                .map(|id| format!("sh -c 'sleep 60; :' reaper SteamLaunch AppId={id} & echo $!; "))
                .collect();
            let mut child = std::process::Command::new("sh")
                .args(["-c", &format!("{games} echo up; wait")])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("the fake gamescope");
            let out = std::io::BufReader::new(child.stdout.take().expect("its stdout"));
            let reapers: Vec<_> = std::io::BufRead::lines(out)
                .map_while(Result::ok)
                .take_while(|l| l != "up")
                .map(|pid| crate::procscan::resolve(pid.parse().unwrap()).expect("a reaper"))
                .collect();
            // A forked reaper carries the outer shell's arguments until it runs its own `sh`.
            let named = |pid: u32| {
                std::fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|args| args.split(|b| *b == 0).any(|a| a == b"SteamLaunch"))
            };
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !reapers.iter().all(|r| named(r.pid)) {
                assert!(std::time::Instant::now() < end, "the reapers start");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            (child, reapers)
        };
        let kept = |pid, ends_with_app| crate::vdisplay::registry::KeptCompositor {
            hdr: false,
            pid: Some(pid),
            ends_with_app,
        };
        let launched = |fp, id, host: u32, procs: &[crate::procscan::ProcRef]| {
            let c = crate::launchreg::claim(Some(fp), Some(id), false, None);
            c.nested_in(
                crate::procscan::resolve(host).expect("the gamescope"),
                false,
            );
            c.launched();
            *c.procs().expect("a record").lock().unwrap() = procs.to_vec();
        };
        let (a, b) = (target("steam:570"), target("steam:730"));

        let (mut one, reapers) = gamescope(&[570]);
        assert!(game_runs_in(one.id()), "seen without a launch record");
        launched("fp-a", "steam:570", one.id(), &reapers);
        let holds = |starts| keeps_a_game(kept(one.id(), false), Some("fp-a"), starts);
        assert!(holds(Some(&b)), "the default keeps A");
        assert!(game_runs_in(one.id()), "and the display pool sees it");
        end_others(GameOnNewLaunch::End);
        assert!(!holds(Some(&b)), "A ends for B");
        assert!(holds(Some(&a)), "A is resumed");
        assert!(holds(None), "nothing starts");
        let other = keeps_a_game(kept(one.id(), false), Some("fp-b"), Some(&b));
        assert!(other, "A is another client's");
        let app = keeps_a_game(kept(one.id(), true), Some("fp-a"), Some(&b));
        assert!(!app, "A is the gamescope's own app");
        launched("fp-a", "steam:730", one.id(), &[]);
        assert!(
            holds(Some(&b)),
            "B runs already: it is adopted, and A stays"
        );

        let (mut two, reapers) = gamescope(&[571, 731]);
        launched("fp-c", "steam:571", two.id(), &reapers[..1]);
        let holds = |starts| keeps_a_game(kept(two.id(), false), Some("fp-c"), starts);
        assert!(
            holds(Some(&b)),
            "the host has no record of the other Steam game"
        );
        for pid in reapers.iter().map(|r| r.pid.to_string()) {
            let _ = std::process::Command::new("pkill")
                .args(["-P", &pid])
                .status();
        }
        let _ = (one.kill(), two.kill(), one.wait(), two.wait());
    }

    /// A session leaves its gamescope with a game in it after the next one's connect asked. The
    /// next session finds the game when its display opens.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_gamescope_let_go_after_the_connect_still_shows_its_game() {
        use crate::vdisplay::{Compositor, DisplayKind, DisplayOwnership, VirtualOutput};
        const TEST: &str = "a_gamescope_let_go_after_the_connect_still_shows_its_game";
        let kept = [("PUNKTFUNK_MONITOR_LINGER_MS", "60000")];
        if !launch_rows::in_scratch_child_with(module_path!(), TEST, &kept) {
            return;
        }
        struct Spawn(u32);
        impl crate::vdisplay::VirtualDisplay for Spawn {
            fn kind(&self) -> DisplayKind {
                DisplayKind::Own(Compositor::Gamescope)
            }
            fn ownership(&self) -> DisplayOwnership {
                DisplayOwnership::Spawned
            }
            fn ends_with_app(&self) -> bool {
                true
            }
            fn create(
                &mut self,
                screen: &crate::vdisplay::Screen,
            ) -> anyhow::Result<VirtualOutput> {
                let mode = screen.mode();
                let at = Some((mode.width, mode.height, mode.refresh_hz));
                let mut out = VirtualOutput::owned(1, at, Box::new(()));
                (out.ownership, out.pid) = (DisplayOwnership::Spawned, Some(self.0));
                Ok(out)
            }
        }
        let mode = punktfunk_core::Mode {
            width: 1280,
            height: 720,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let launch = SessionLaunch {
            owner: owner("fp-next"),
            target: Some(target("steam:730")),
            claim: None,
            stamp: None,
            life: crate::lifecycle::Lifecycle::new(),
            after_exit: Arc::new(|| {}),
        };
        let route = Some(&crate::vdisplay::GamescopeRoute::Spawn);
        let finds = || launch.finds_a_kept_game(Compositor::Gamescope, route, None, mode);
        let mut other: Box<dyn crate::vdisplay::VirtualDisplay> =
            Box::new(Spawn(std::process::id()));
        let quit = Arc::<std::sync::atomic::AtomicBool>::default();
        let glass = Default::default();
        let shown =
            crate::vdisplay::registry::acquire(&mut other, mode, None, glass, quit, None).unwrap();
        assert!(!finds(), "the other session still shows it");
        drop(shown);
        assert!(finds());
        crate::vdisplay::registry::release(None);
        assert!(!finds(), "gone");
    }

    /// A link starts a closed launcher as the launch's own process, and the launcher stays open
    /// after its game. The game's end still ends the session, and the launcher runs on.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launcher_its_link_started_does_not_hold_the_session() {
        // Ending the game credits play time to the config dir: no test that snapshots a scratch
        // config dir may run meanwhile.
        let _config = crate::identity::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let td = tempfile::tempdir().expect("tempdir");
        let path = |name: &str| td.path().join(name);
        std::fs::create_dir(path("game")).unwrap();
        // Long enough to outlive the shim window.
        std::fs::write(path("game/run.sh"), "sleep 7\n:\n").unwrap();
        let launcher =
            "cd \"$(dirname \"$0\")\"\necho $$ > pid\nsh \"$PWD/game/run.sh\" &\nsleep 90\n:\n";
        std::fs::write(path("launcher.sh"), launcher).unwrap();

        let (fp, id) = ("fp-link-launcher", "custom:link-launcher");
        let mut target = target(id);
        target.command = Some(format!(
            "sh '{}' 'hydralauncher://run?shop=steam&objectId=1'",
            path("launcher.sh").display()
        ));
        target.detect = crate::library::DetectSpec::dir(path("game").canonicalize().unwrap());
        let owner = owner(fp);
        let claim =
            crate::launchreg::claim(Some(fp), Some(id), false, crate::gamelease::launch_clock());
        let at = SpawnAt::desk(crate::vdisplay::Compositor::Wlroots);
        let spawned = spawn(Some(&target), &owner, Some(&claim), at);
        assert!(spawned.now, "the launcher was started");
        let exits = Arc::new(AtomicUsize::new(0));
        let seen = exits.clone();
        let lease = lease(
            &target,
            &owner,
            claim.stamp(),
            Some(&claim),
            spawned,
            LeaseWatch::default(),
            Box::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let deadline = Instant::now() + Duration::from_secs(20) + SLOW_DISK;
        while Instant::now() < deadline && exits.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        let pid: i32 = (std::fs::read_to_string(path("pid")).unwrap().trim())
            .parse()
            .unwrap();
        // SAFETY: signal 0 sends nothing, and the pid leads the group this launch made.
        let launcher_up = unsafe { libc::kill(pid, 0) == 0 };
        // SAFETY: as above; the group holds the stand-in launcher alone.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        assert_eq!(exits.load(Ordering::SeqCst), 1, "the game's end was missed");
        assert!(launcher_up, "the launcher went down with its game");
        assert_eq!(lease.shared().state(), GameState::Exited);
    }

    /// A reconnect adopts the running launch and spawns nothing, so its lease gets no pid
    /// of its own. It still has to watch the process the first session started: quitting the
    /// game must end the session that came back. The Windows pid-only shape, driven here.
    #[test]
    fn a_reconnect_still_ends_when_the_first_sessions_game_exits() {
        // Ending the game credits play time to the config dir: no test that snapshots a scratch
        // config dir may run meanwhile.
        let _config = crate::identity::CONFIG_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (fp, id) = ("fp-adopt-exit", "custom:adopt-exit");
        let (target, owner) = (target(id), owner(fp));
        let mut game = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn the fake game");

        let claim =
            crate::launchreg::claim(Some(fp), Some(id), false, crate::gamelease::launch_clock());
        assert!(claim.must_spawn(), "the first session starts the title");
        claim.launched();
        let spawned = Spawned {
            now: true,
            pid: Some(game.id()),
            ..Spawned::default()
        };
        let first = lease(
            &target,
            &owner,
            claim.stamp(),
            Some(&claim),
            spawned,
            LeaseWatch::default(),
            Box::new(|| {}),
        );
        assert!(matches!(first.shared().kind(), LeaseKind::Child));
        // Past the shim window the pid is the game, and the record learns it.
        std::thread::sleep(SHIM_WINDOW + Duration::from_millis(1_500));
        assert_eq!(first.shared().state(), GameState::Running);
        drop(first);
        drop(claim);

        let claim =
            crate::launchreg::claim(Some(fp), Some(id), false, crate::gamelease::launch_clock());
        assert!(
            !claim.must_spawn(),
            "the reconnect adopts the running launch"
        );
        assert_eq!(claim.adopted(), Some(crate::launchreg::Liveness::Running));
        let exits = Arc::new(AtomicUsize::new(0));
        let seen = exits.clone();
        let second = lease(
            &target,
            &owner,
            claim.stamp(),
            Some(&claim),
            Spawned::default(),
            LeaseWatch::default(),
            Box::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        );
        assert!(
            matches!(second.shared().kind(), LeaseKind::Adopted),
            "the lease of a reconnect must watch what the first session started"
        );

        // The player quits. Reaped here: a zombie keeps `/proc/<pid>` and looks alive.
        let _ = game.kill();
        let _ = game.wait();
        let deadline = Instant::now() + EXIT_CONFIRM + Duration::from_secs(5) + SLOW_DISK;
        while Instant::now() < deadline && exits.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            exits.load(Ordering::SeqCst),
            1,
            "quitting the game after a reconnect must end the session"
        );
        assert_eq!(second.shared().state(), GameState::Exited);
        drop(second);
        // The registry is process-wide: leave it as it was.
        claim.abandon();
    }

    /// A gamescope without `--steam` never names the game in focus, so a Steam title launched
    /// there waits for no window, and the end of its process ends the session.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_steam_title_without_steam_mode_ends_on_its_process() {
        const TEST: &str = "a_steam_title_without_steam_mode_ends_on_its_process";
        if !launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        launch_rows::settings(true);
        let start = |names_steam_game| {
            // No real title has this appid, so the lease finds no process of the box's.
            let mut target = target("steam:4294967295");
            target.detect.steam_appid = Some(u32::MAX);
            target.command = Some("steam steam://rungameid/4294967295".into());
            let life = crate::lifecycle::Lifecycle::new();
            let launch = SessionLaunch {
                owner: owner("fp-steam-mode"),
                target: Some(target),
                claim: None,
                stamp: None,
                life: life.clone(),
                after_exit: Arc::new(|| {}),
            };
            let at = Landed {
                compositor: crate::vdisplay::Compositor::Gamescope,
                nests: true,
                // The display's own spawn ran the command, so the test starts no Steam.
                spawned_here: true,
                seat: None,
                pid: Some(std::process::id()),
                names_steam_game,
                joined: false,
            };
            let extras = LeaseExtras {
                window: true,
                steam_exit: true,
                ..LeaseExtras::default()
            };
            seen::take();
            let game = launch.start(&at, extras).expect("a lease");
            let gamescope = game.shared().gamescope;
            assert_eq!(
                gamescope.map(|g| g.pid),
                at.pid,
                "ending the game closes it"
            );
            let window = seen::take().into_iter().find_map(|step| match step {
                seen::Step::Lease { window, .. } => Some(window),
                _ => None,
            });
            seen::fire_exit();
            let ended = life.reason();
            life.stop_flag().store(true, Ordering::SeqCst);
            (window.expect("a lease was opened"), ended)
        };
        assert_eq!(start(true), (Some("gamescope"), None));
        let exited = Some(crate::events::SessionEndReason::GameExited);
        assert_eq!(start(false), (None, exited));
    }

    /// The launch hands its lease a launcher's window to wait for, where the entry names what to
    /// recognize the launcher by.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launcher_s_lease_waits_for_its_window() {
        const TEST: &str = "a_launcher_s_lease_waits_for_its_window";
        if !launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let window = |detect| {
            let launch = SessionLaunch {
                owner: owner("fp-launcher"),
                target: Some(LaunchTarget {
                    launcher: true,
                    detect,
                    ..target("custom:launcher")
                }),
                claim: None,
                stamp: None,
                life: crate::lifecycle::Lifecycle::new(),
                after_exit: Arc::new(|| {}),
            };
            let at = Landed {
                // Its list reads as empty where none runs.
                compositor: crate::vdisplay::Compositor::Hyprland,
                nests: true,
                spawned_here: true,
                seat: None,
                pid: None,
                names_steam_game: false,
                joined: false,
            };
            let extras = LeaseExtras {
                window: true,
                ..LeaseExtras::default()
            };
            seen::take();
            let _lease = launch.start(&at, extras).expect("a lease");
            let steps = seen::take().into_iter();
            steps.last().and_then(|step| match step {
                seen::Step::Lease { window, .. } => window,
                _ => None,
            })
        };
        let named = crate::library::DetectSpec::exe("/nowhere/launcher");
        assert_eq!(window(named), Some("launcher"));
        assert_eq!(window(crate::library::DetectSpec::default()), None);
    }

    /// A title that Steam doesn't start is refused in a kept gamescope that runs with `--steam`,
    /// and nothing is started. A Steam title, and any title elsewhere, is not this rule's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_kept_steam_gamescope_refuses_a_title_it_would_hide() {
        let at = |pid, names_steam_game| Landed {
            compositor: crate::vdisplay::Compositor::Gamescope,
            nests: true,
            spawned_here: false,
            seat: None,
            pid,
            names_steam_game,
            joined: false,
        };
        let title = |command: &str| LaunchTarget {
            command: Some(command.into()),
            ..target("custom:rom")
        };
        let (rom, steam) = (
            title("retroarch -L core.so rom.iso"),
            title("steam steam://rungameid/570"),
        );
        assert!(at(Some(7), true).hides(&rom));
        assert!(!at(Some(7), true).hides(&steam));
        assert!(
            !at(Some(7), false).hides(&rom),
            "a gamescope without --steam"
        );
        assert!(!at(None, true).hides(&rom), "not a gamescope of the pool");
        assert!(
            !at(Some(7), true).hides(&target("custom:rom")),
            "no command"
        );
        let own = Landed {
            spawned_here: true,
            ..at(Some(7), true)
        };
        assert!(!own.hides(&rom), "spawned around the title");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let launch = SessionLaunch {
            owner: owner("fp-hidden"),
            target: Some(rom),
            claim: None,
            stamp: None,
            life: crate::lifecycle::Lifecycle::new(),
            after_exit: Arc::new(|| {}),
        };
        let extras = LeaseExtras {
            outcome: Some(tx),
            ..LeaseExtras::default()
        };
        seen::take();
        assert!(launch.start(&at(Some(7), true), extras).is_none());
        assert!(seen::take().is_empty(), "nothing was started or leased");
        let told = rx.try_recv().expect("the client is told");
        assert_eq!(told.kind, punktfunk_core::quic::LaunchOutcomeKind::Refused);
        assert_eq!(told.message_id, "launch_steam_game_running");
        assert!(told
            .message
            .starts_with("Couldn't start Test Title custom:rom — "));
    }
}

/// What a plane hands this layer, recorded per thread so a test reads it without a display. A
/// test also fires the exit rule a plane gave its lease, and can say the box switched sessions.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg(test)]
pub(crate) mod seen {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;

    /// [`super::LaunchOwner`] as [`super::prepare`] received it.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct Owner {
        pub client: String,
        pub fingerprint: Option<String>,
        pub plane: crate::events::Plane,
        pub preset: Option<String>,
        pub profile: Option<String>,
        /// `None` for the desk's pads.
        pub pad_kind: Option<punktfunk_core::config::GamepadPref>,
        pub roster: bool,
        pub pad_device: Option<String>,
        pub screen: Option<(u32, u32)>,
    }

    /// [`super::SpawnAt`] as [`super::spawn`] received it.
    #[cfg(target_os = "linux")]
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct At {
        pub compositor: crate::vdisplay::Compositor,
        pub nested_spawn: bool,
        pub seat: Option<String>,
        pub place: crate::library::Place,
        pub compositor_pid: Option<u32>,
        pub joined: bool,
    }

    /// One call into the layer, in call order.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) enum Step {
        /// `gone` is what the session's end check said as the launch began.
        Prepare {
            owner: Owner,
            title: Option<String>,
            gone: bool,
        },
        /// `now` and `child` are what `spawn` returned.
        Spawn {
            title: Option<String>,
            #[cfg(target_os = "linux")]
            at: At,
            now: bool,
            child: bool,
        },
        /// [`super::end_on_game_exit`] built a rule; `box_session` says it took a mark.
        ExitRule { box_session: bool },
        Lease {
            nested: bool,
            scope_pid: Option<u32>,
            window: Option<&'static str>,
            outcome: bool,
            stamp: Option<f64>,
        },
    }

    type Exit = Arc<dyn Fn() + Send + Sync>;

    thread_local! {
        static STEPS: RefCell<Vec<Step>> = const { RefCell::new(Vec::new()) };
        static EXIT: RefCell<Option<Exit>> = const { RefCell::new(None) };
        static SWITCHED: Cell<bool> = const { Cell::new(false) };
    }

    /// Every step recorded on this thread since the last call.
    pub(crate) fn take() -> Vec<Step> {
        STEPS.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    /// Fires the exit rule the last lease on this thread was given, as its watcher would.
    pub(crate) fn fire_exit() {
        let exit = EXIT.with(|e| e.borrow().clone());
        exit.expect("a lease was opened on this thread")();
    }

    /// From now on, on this thread, every box-session mark reads as left.
    pub(crate) fn switch_sessions(on: bool) {
        SWITCHED.with(|s| s.set(on));
    }

    pub(super) fn session_left(mark: crate::vdisplay::SessionMark) -> bool {
        SWITCHED.with(Cell::get) || crate::vdisplay::session_left(mark)
    }

    fn push(step: Step) {
        STEPS.with(|s| s.borrow_mut().push(step));
    }

    pub(super) fn prepare(
        target: Option<&super::LaunchTarget>,
        owner: &super::LaunchOwner,
        gone: &dyn Fn() -> bool,
    ) {
        let (pad_kind, roster, pad_device) = match &owner.pads {
            super::Pads::Session {
                kind,
                roster,
                device,
            } => (Some(*kind), roster.is_some(), device.clone()),
            super::Pads::Desk(_) => (None, false, None),
        };
        push(Step::Prepare {
            owner: Owner {
                client: owner.client.clone(),
                fingerprint: owner.fingerprint.clone(),
                plane: owner.plane,
                preset: owner.preset.as_ref().map(|p| p.id.clone()),
                profile: owner.profile.as_ref().map(|p| p.id.clone()),
                pad_kind,
                roster,
                pad_device,
                screen: owner.screen.map(|s| (s.width, s.height)),
            },
            title: target.map(|t| t.game.title.clone()),
            gone: gone(),
        });
    }

    pub(super) fn spawn(
        target: Option<&super::LaunchTarget>,
        #[cfg(target_os = "linux")] at: &super::SpawnAt<'_>,
    ) {
        push(Step::Spawn {
            title: target.map(|t| t.game.title.clone()),
            #[cfg(target_os = "linux")]
            at: At {
                compositor: at.compositor,
                nested_spawn: at.nested_spawn,
                seat: at.seat.map(str::to_string),
                place: at.place,
                compositor_pid: at.compositor_pid,
                joined: at.joined,
            },
            now: false,
            child: false,
        });
    }

    pub(super) fn spawned(now: bool, child: bool) {
        STEPS.with(|s| {
            let mut steps = s.borrow_mut();
            if let Some(Step::Spawn {
                now: n, child: c, ..
            }) = steps
                .iter_mut()
                .rev()
                .find(|s| matches!(s, Step::Spawn { .. }))
            {
                (*n, *c) = (now, child);
            }
        });
    }

    pub(super) fn exit_rule(box_session: bool) {
        push(Step::ExitRule { box_session });
    }

    /// Records the lease's inputs and keeps its exit rule for [`fire_exit`].
    pub(super) fn lease(
        extras: &super::LeaseWatch,
        stamp: Option<f64>,
        on_exit: crate::gamelease::OnExit,
    ) -> crate::gamelease::OnExit {
        push(Step::Lease {
            nested: extras.nested,
            scope_pid: extras.scope_pid,
            window: extras.window.as_ref().map(window_kind),
            outcome: extras.outcome.is_some(),
            stamp,
        });
        let exit: Exit = Arc::from(on_exit);
        EXIT.with(|e| *e.borrow_mut() = Some(exit.clone()));
        Box::new(move || exit())
    }

    fn window_kind(w: &crate::gamelease::WindowSource) -> &'static str {
        match *w {
            #[cfg(target_os = "linux")]
            crate::gamelease::WindowSource::Toplevels { .. } => "toplevels",
            #[cfg(target_os = "linux")]
            crate::gamelease::WindowSource::Gamescope { .. } => "gamescope",
            #[cfg(target_os = "linux")]
            crate::gamelease::WindowSource::Launcher(_) => "launcher",
        }
    }
}

/// How each plane starts a game: one table of rows and the answer each plane gives today, which
/// each plane's tests run through that plane's own launch code. Both planes reach every row; the
/// rows that need gamescope or a joined head run on Linux only. The answers include holes; a row
/// changes only with the behaviour it pins.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[cfg_attr(not(feature = "gamestream"), allow(dead_code))]
pub(crate) mod launch_rows {
    use super::seen;
    use crate::events::Plane;
    // Only tests that build on Linux alone reach the second one through here.
    #[cfg_attr(not(target_os = "linux"), allow(unused_imports))]
    pub(crate) use crate::test_support::{in_scratch_child, in_scratch_child_with};
    use punktfunk_core::config::GamepadPref;
    use punktfunk_core::quic::LaunchOutcomeKind as Told;

    /// The peer address a GameStream session labels its launch with.
    pub(crate) const PEER: &str = "127.0.0.1";
    /// The stream's picture on both planes.
    pub(crate) const SCREEN: (u32, u32) = (1280, 720);
    /// The native session's preset id, and the profile id of both planes' sessions.
    pub(crate) const PRESET: &str = "handheld";
    pub(crate) const PROFILE: &str = "0f0f0f0f0f0f";
    /// What a title runs: a copy of `sleep` in the scratch config dir, for 30 s. An absolute
    /// path lets a lease that adopts find it, and a binary of its own keeps a game's end from
    /// matching the `sleep` other tests run.
    pub(crate) fn command() -> String {
        let game = pf_paths::config_dir().join("row-game");
        if !game.exists() {
            std::fs::copy("/bin/sleep", &game).expect("copy sleep as the game");
        }
        format!("{} 30", game.display())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Row {
        /// A title, nothing of it running.
        Spawns,
        /// The same client's copy of the title still runs.
        Adopts,
        /// gamescope was spawned by this session's display, with the title as its child.
        #[cfg(target_os = "linux")]
        NestedSpawnedHere,
        /// A kept gamescope is reused: the title goes into the live session.
        #[cfg(target_os = "linux")]
        NestedReused,
        /// The session shows another device's head, and asks for no title.
        #[cfg(target_os = "linux")]
        Joined,
        /// The display mirrors a physical monitor.
        Mirrored,
        NoTitle,
        /// The title's files are missing and never arrive.
        FilesNeverCome,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Title {
        None,
        Runs,
        FilesNeverCome,
    }

    /// What a row's driver builds.
    pub(crate) struct Setup {
        pub title: Title,
        /// This client's earlier launch of the title is still the host's.
        pub running_already: bool,
        /// The display is a bare-spawn gamescope; `Some(true)` when this session spawned it.
        #[cfg(target_os = "linux")]
        pub gamescope: Option<bool>,
        pub joined: bool,
        pub mirrored: bool,
    }

    /// What the lease was opened with.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct Lease {
        pub nested: bool,
        pub scope_pid: Option<u32>,
        pub window: Option<&'static str>,
        pub outcome: bool,
        /// The lease adopts against the earlier launch's stamp.
        pub stamp_is_original: bool,
    }

    /// One plane's answer to one row.
    #[derive(Clone, Debug, PartialEq)]
    pub(crate) struct Answer {
        pub owner: seen::Owner,
        /// `prepare` was handed a title.
        pub prepared_title: bool,
        /// `spawn` was handed a title.
        pub spawn_title: bool,
        pub started: bool,
        /// `spawn` started a process of its own.
        pub child: bool,
        #[cfg(target_os = "linux")]
        pub at: seen::At,
        /// The lease's exit rule took a box-session mark. `None` without a lease: a rule no
        /// lease holds never runs.
        pub exit_rule: Option<bool>,
        pub lease: Option<Lease>,
        /// A guard holds the lease, and its drop leaves the game for this device to reclaim.
        pub guard: bool,
        /// What the client was told on the launch channel, in order.
        pub told: Vec<Told>,
    }

    /// One row of the table.
    pub(crate) struct Case {
        pub row: Row,
        pub setup: Setup,
        pub gamestream: Answer,
        pub native: Answer,
    }

    /// The owner each plane names on every row. `fp` is the session's device fingerprint.
    pub(crate) fn owner(plane: Plane, fp: &str) -> seen::Owner {
        match plane {
            Plane::Gamestream => seen::Owner {
                client: PEER.into(),
                fingerprint: Some(fp.into()),
                plane,
                preset: None,
                profile: Some(PROFILE.into()),
                pad_kind: Some(GamepadPref::Xbox360),
                roster: true,
                pad_device: Some(fp.into()),
                screen: Some(SCREEN),
            },
            _ => seen::Owner {
                client: fp[..12].into(),
                fingerprint: Some(fp.into()),
                plane,
                preset: Some(PRESET.into()),
                profile: Some(PROFILE.into()),
                pad_kind: Some(GamepadPref::DualSense),
                roster: true,
                pad_device: Some(fp.into()),
                screen: Some(SCREEN),
            },
        }
    }

    /// Where a launch lands on Linux: the compositor the session's display runs. Both planes
    /// read the seat and the compositor process off the display pool, which holds no display
    /// in a test, so the table pins neither.
    #[cfg(target_os = "linux")]
    fn at(compositor: crate::vdisplay::Compositor, nested_spawn: bool) -> seen::At {
        seen::At {
            compositor,
            nested_spawn,
            seat: None,
            place: crate::library::Place::Stream,
            compositor_pid: None,
            joined: false,
        }
    }

    /// A title that runs, on a desktop's own display, nothing of it running yet.
    pub(crate) fn plain() -> Setup {
        Setup {
            title: Title::Runs,
            running_already: false,
            #[cfg(target_os = "linux")]
            gamescope: None,
            joined: false,
            mirrored: false,
        }
    }

    /// The stamp of the launch a row finds still running.
    pub(crate) const ORIGINAL_STAMP: f64 = 12.5;

    /// This device's earlier launch of `id`, launched and released as a dropped session leaves
    /// it: the next claim of the same title adopts it.
    pub(crate) fn launched_before(fp: &str, id: Option<&str>) {
        let earlier = crate::launchreg::claim(Some(fp), id, false, Some(ORIGINAL_STAMP));
        earlier.launched();
    }

    /// The answer the recorded `steps` give. The layer is called in one order: `prepare`,
    /// `spawn`, at most one exit rule, then at most one lease.
    pub(crate) fn answer(steps: Vec<seen::Step>, guard: bool, told: Vec<Told>) -> Answer {
        use seen::Step;
        let mut steps = steps.into_iter();
        let Some(Step::Prepare { owner, title, .. }) = steps.next() else {
            panic!("the plane's first call is not `prepare`");
        };
        let Some(Step::Spawn {
            title: spawn_title,
            #[cfg(target_os = "linux")]
            at,
            now,
            child,
        }) = steps.next()
        else {
            panic!("the plane's second call is not `spawn`");
        };
        let (mut exit_rule, mut lease) = (None, None);
        for step in steps {
            match step {
                Step::ExitRule { box_session } if exit_rule.is_none() && lease.is_none() => {
                    exit_rule = Some(box_session);
                }
                Step::Lease {
                    nested,
                    scope_pid,
                    window,
                    outcome,
                    stamp,
                } if lease.is_none() => {
                    lease = Some(Lease {
                        nested,
                        scope_pid,
                        window,
                        outcome,
                        stamp_is_original: stamp == Some(ORIGINAL_STAMP),
                    });
                }
                other => panic!("a call out of order: {other:?}"),
            }
        }
        Answer {
            owner,
            prepared_title: title.is_some(),
            spawn_title: spawn_title.is_some(),
            started: now,
            child,
            #[cfg(target_os = "linux")]
            at,
            exit_rule: lease.as_ref().and(exit_rule),
            lease,
            guard,
            told,
        }
    }

    /// Runs its closure when dropped: stands in for a session's display in a drop order.
    pub(crate) struct OnDrop<F: FnMut()>(pub F);

    impl<F: FnMut()> Drop for OnDrop<F> {
        fn drop(&mut self) {
            (self.0)()
        }
    }

    /// The console lists `title` only as a game in its reconnect window: the published row is
    /// gone and the guard has dropped.
    pub(crate) fn only_grace_row(title: &str) -> bool {
        let rows: Vec<_> = crate::session_status::games()
            .into_iter()
            .filter(|g| g.title == title)
            .collect();
        rows.iter().any(|g| g.state == "grace")
            && rows.iter().all(|g| matches!(g.state, "grace" | "detached"))
    }

    /// The rows, with each plane's answer. `fp` is each plane's device fingerprint.
    pub(crate) fn cases(gs_fp: &str, native_fp: &str) -> Vec<Case> {
        #[cfg(target_os = "linux")]
        use crate::vdisplay::Compositor::{Gamescope, Kwin};
        let gs = owner(Plane::Gamestream, gs_fp);
        let native = owner(Plane::Native, native_fp);
        // GameStream's lease: the window the compositor lists, no outcome channel, no scope.
        let gs_lease = |nested, window, stamp_is_original| Lease {
            nested,
            scope_pid: None,
            window,
            outcome: false,
            stamp_is_original,
        };
        // Native's: the window the compositor lists, the launch channel, and a scope it reads
        // from the display registry, which holds no display in a test.
        let native_lease = |nested, window, stamp_is_original| Lease {
            nested,
            scope_pid: None,
            window,
            outcome: true,
            stamp_is_original,
        };
        #[cfg(target_os = "linux")]
        let toplevels = Some("toplevels");
        #[cfg(not(target_os = "linux"))]
        let toplevels = None;
        // Off Linux no launch takes a box-session mark.
        let mark = cfg!(target_os = "linux");
        let plain = plain();
        let spawns = |owner: &seen::Owner, lease: Lease, told: Vec<Told>| Answer {
            owner: owner.clone(),
            prepared_title: true,
            spawn_title: true,
            started: true,
            child: true,
            #[cfg(target_os = "linux")]
            at: at(Kwin, false),
            exit_rule: Some(mark),
            lease: Some(lease),
            guard: true,
            told,
        };
        let nothing = |owner: &seen::Owner, prepared_title, told| Answer {
            owner: owner.clone(),
            prepared_title,
            spawn_title: false,
            started: false,
            child: false,
            #[cfg(target_os = "linux")]
            at: at(Kwin, false),
            exit_rule: None,
            lease: None,
            guard: false,
            told,
        };
        vec![
            Case {
                row: Row::Spawns,
                setup: Setup { ..plain },
                gamestream: spawns(&gs, gs_lease(false, toplevels, false), vec![]),
                native: spawns(
                    &native,
                    native_lease(false, toplevels, false),
                    vec![Told::Spawned],
                ),
            },
            Case {
                row: Row::Adopts,
                setup: Setup {
                    running_already: true,
                    ..plain
                },
                gamestream: Answer {
                    started: false,
                    child: false,
                    ..spawns(&gs, gs_lease(false, toplevels, true), vec![])
                },
                native: Answer {
                    started: false,
                    child: false,
                    ..spawns(
                        &native,
                        native_lease(false, toplevels, true),
                        vec![Told::AdoptedUnknown],
                    )
                },
            },
            #[cfg(target_os = "linux")]
            Case {
                row: Row::NestedSpawnedHere,
                setup: Setup {
                    gamescope: Some(true),
                    ..plain
                },
                gamestream: Answer {
                    child: false,
                    at: at(Gamescope, true),
                    exit_rule: Some(false),
                    ..spawns(&gs, gs_lease(true, None, false), vec![])
                },
                native: Answer {
                    child: false,
                    at: at(Gamescope, true),
                    exit_rule: Some(false),
                    ..spawns(
                        &native,
                        native_lease(true, None, false),
                        vec![Told::Spawned],
                    )
                },
            },
            #[cfg(target_os = "linux")]
            Case {
                row: Row::NestedReused,
                setup: Setup {
                    gamescope: Some(false),
                    ..plain
                },
                gamestream: Answer {
                    at: at(Gamescope, false),
                    exit_rule: Some(false),
                    ..spawns(&gs, gs_lease(true, None, false), vec![])
                },
                native: Answer {
                    at: at(Gamescope, false),
                    exit_rule: Some(false),
                    ..spawns(
                        &native,
                        native_lease(true, None, false),
                        vec![Told::Spawned],
                    )
                },
            },
            #[cfg(target_os = "linux")]
            Case {
                row: Row::Joined,
                setup: Setup {
                    title: Title::None,
                    joined: true,
                    ..plain
                },
                gamestream: Answer {
                    at: seen::At {
                        joined: true,
                        ..at(Kwin, false)
                    },
                    ..nothing(&gs, false, vec![])
                },
                native: Answer {
                    at: seen::At {
                        joined: true,
                        ..at(Kwin, false)
                    },
                    ..nothing(&native, false, vec![])
                },
            },
            Case {
                row: Row::Mirrored,
                setup: Setup {
                    mirrored: true,
                    ..plain
                },
                gamestream: spawns(&gs, gs_lease(false, toplevels, false), vec![]),
                native: spawns(
                    &native,
                    native_lease(false, toplevels, false),
                    vec![Told::Spawned],
                ),
            },
            Case {
                row: Row::NoTitle,
                setup: Setup {
                    title: Title::None,
                    ..plain
                },
                gamestream: nothing(&gs, false, vec![]),
                native: nothing(&native, false, vec![]),
            },
            Case {
                row: Row::FilesNeverCome,
                setup: Setup {
                    title: Title::FilesNeverCome,
                    ..plain
                },
                // GameStream has no channel to tell the player; it only logs.
                gamestream: nothing(&gs, true, vec![]),
                native: nothing(&native, true, vec![Told::Refused]),
            },
        ]
    }

    /// A library title of its own for each row, so no row adopts another's launch. `missing`
    /// makes a plugin's title whose files are not on the box and whose plugin never answers.
    pub(crate) fn add_title(
        name: &str,
        missing: bool,
        command: &str,
        prep: &[crate::hooks::PrepCmd],
    ) -> String {
        let launch = serde_json::json!({"kind": "command", "value": command});
        let entry = if missing {
            let input = serde_json::json!({
                "external_id": name, "title": name, "launch": launch,
                "install": {"state": "missing"}, "prep": prep,
            });
            let outcome = crate::library::reconcile_provider(
                "pf-test-store",
                None,
                vec![serde_json::from_value(input).expect("a provider entry")],
            )
            .expect("the provider's titles are stored");
            match outcome {
                crate::library::MutateOutcome::Done(entries) => {
                    entries.into_iter().next().expect("one title")
                }
                _ => panic!("the provider's titles are refused"),
            }
        } else {
            let input = serde_json::json!({"title": name, "launch": launch, "prep": prep});
            crate::library::add_custom(serde_json::from_value(input).expect("an entry"), false)
                .expect("the title is stored")
        };
        crate::library::GameEntry::from(entry).id
    }

    /// The prep steps a title runs: each appends its name to `log`, and its undo `undo-<name>`.
    pub(crate) fn prep_steps(log: &std::path::Path) -> Vec<crate::hooks::PrepCmd> {
        ["a", "b"]
            .iter()
            .map(|step| crate::hooks::PrepCmd {
                run: format!("echo {step} >> {}", log.display()),
                undo: Some(format!("echo undo-{step} >> {}", log.display())),
                elevated: false,
            })
            .collect()
    }

    /// The lines `log` holds once it has `want` of them, or after ten seconds.
    pub(crate) fn log_lines(log: &std::path::Path, want: usize) -> Vec<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let lines: Vec<String> = std::fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            if lines.len() >= want || std::time::Instant::now() > deadline {
                return lines;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// The settings a row runs under: a drop opens a day-long reconnect window, so a guard's
    /// fingerprint can be read back through [`crate::gamelease::readopt`].
    pub(crate) fn settings(session_on_game_exit: bool) {
        use crate::session_settings::{GameOnSessionEnd, SessionSettings};
        crate::session_settings::store()
            .set(SessionSettings {
                game_on_session_end: GameOnSessionEnd::Always,
                session_on_game_exit,
                disconnect_grace_seconds: 86_400,
                ..SessionSettings::default()
            })
            .expect("the settings are stored");
    }

    /// Whether a guard's drop left `id` for `fp` to reclaim: [`settings`] arms a reconnect
    /// window under the guard's fingerprint.
    pub(crate) fn reclaimable(fp: &str, id: Option<&str>) -> bool {
        !crate::gamelease::readopt(Some(fp), id).is_empty()
    }
}

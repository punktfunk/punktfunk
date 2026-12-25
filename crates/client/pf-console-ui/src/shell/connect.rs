//! The connect pipeline: a press on a host or a game, the profile and seat checks before
//! the dial, the connecting card, and the launch hold until the game is up.

use super::{Shell, ToastKind};
use crate::anim::Spring;
pub(super) use crate::core::connect::{Connect, Connecting, Event};
use crate::core::{connect, seat};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::{ConnectIntent, Nav, ProfileAsk, Screen};
use pf_client_core::connect::{ConnectAttempt, ConnectOutcome, ExitRoute, HostTarget};
use pf_client_core::console::OverlayAction;
use pf_client_core::library::LocalLaunch;
use pf_client_core::profiles::{ListedProfile, UnlockNeed};
use pf_client_core::unlock::{self, Gate, Pending};
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use skia_safe::Rect;

impl Connect {
    pub(super) fn launching_mut(&mut self) -> Option<&mut Launching> {
        match self {
            Connect::Launching(l) => Some(l),
            _ => None,
        }
    }

    pub(super) fn playing_here_mut(&mut self) -> Option<&mut PlayingHere> {
        match self {
            Connect::PlayingHere(p) => Some(p),
            _ => None,
        }
    }

    /// The launch on this device not yet up: its hold, or the watch Back left.
    fn here(&self) -> Option<&Launching> {
        match self {
            Connect::Launching(l) | Connect::Watching(l) if l.local => Some(l),
            _ => None,
        }
    }

    fn here_mut(&mut self) -> Option<&mut Launching> {
        match self {
            Connect::Launching(l) | Connect::Watching(l) if l.local => Some(l),
            _ => None,
        }
    }

    /// The hold that asks the host after its title: up, watched, or behind a title playing here.
    fn polling(&mut self) -> Option<&mut Launching> {
        match self {
            Connect::Launching(l)
            | Connect::Watching(l)
            | Connect::PlayingHere(PlayingHere { hold: l, .. }) => Some(l),
            _ => None,
        }
    }
}

/// The last dial the shell raised, which its end is read against.
pub(super) struct Dialed {
    /// The dial again: its profile named, its checks behind it.
    intent: ConnectIntent,
    /// What core's `exit_route` reads: the profile named, the retry, the unlock carried.
    attempt: ConnectAttempt,
    /// The dial streamed: an unknown profile after that is a toast.
    streamed: bool,
}

/// Where the launch hold asks after its title: the shelf's host, on the
/// management lane the shelf already reads `/status` from.
#[derive(Clone, Debug)]
pub(crate) struct LaunchHost {
    pub(super) id: String,
    pub(super) addr: String,
    pub(super) mgmt: u16,
    pub(super) fp_hex: String,
}

/// One screen from the press to the game: the cover leaves its shelf tile, and
/// holds — through the dial, then over the stream — until the game is up.
///
/// Every launch begins with the launcher's own window (Steam booting, a
/// desktop) — the first thing a player would otherwise see of a game. The host tells
/// `launching` from `running` per lease (`punktfunk-host`'s `game::gamelease`), and a
/// paired client may read it, so the hold polls that until it changes.
///
/// Raised at the press rather than at the first frame, because the shelf is
/// only on screen then — it is the one moment the cover has somewhere to fly
/// FROM — and holding from there means the launcher is never seen at all.
/// Replaces the [`Connecting`] card for a game launch; the two would otherwise
/// be two takeovers for one act.
pub(crate) struct Launching {
    pub(super) host: LaunchHost,
    pub(super) title: String,
    /// `PC · 2024 · Steam` — where the host filed it, in the order a player scans it.
    pub(super) facts: String,
    /// `Host: 1080p60 DualSense` — what the host set for this game; empty when nothing.
    pub(super) host_line: String,
    /// Studio, and the genres joined; either may be empty, and an older host sends neither.
    pub(super) developer: String,
    pub(super) genres: String,
    /// Backdrop and copy fade, 0 → 1.
    pub(super) appear: f64,
    /// How far a takeover's field was up when the hold began. The hold's field starts there:
    /// the shelf never shows between a connect card and the hold.
    pub(super) ground: f64,
    /// The cover's flight out of its tile, 0 (tile) → 1 (settled).
    pub(super) flight: Spring,
    /// The tile it leaves, in the shell's layout space. Empty = no tile to
    /// leave (a keyboard launch off a culled row), so it arrives in place.
    pub(super) from: Rect,
    /// The dial landed. Before it, a press cancels the connect and there is no
    /// session to ask the host about; after it, a press shows the stream.
    pub(super) connected: bool,
    pub(super) since: f64,
    pub(super) last_poll: f64,
    /// `status_gen` when the hold began; a state read before that describes
    /// an earlier launch of the same title and must not end this one.
    pub(super) base_gen: u64,
    /// `status_gen` when the last poll went out — the next waits for it to move.
    pub(super) poll_gen: u64,
    /// The game is up and the host is waiting for its window.
    pub(super) window_wait: bool,
    /// The title's files, while the host fetches them before it opens the stream.
    pub(super) download: Option<pf_client_core::library::DownloadProgress>,
    /// Why the hold gave up, once it has. Latched: the hold holds the screen and says this
    /// instead of sliding away onto a desktop nobody asked for.
    pub(super) failed: Option<String>,
    /// The title starts on this device's own host: no stream lies under the hold, and
    /// `connected` is the host's answer to [`ConsoleCmd::LaunchLocal`].
    pub(super) local: bool,
    /// When the host first listed nothing for the title on this device; `None` while it
    /// lists it. A failed `/status` read lists nothing too, so one alone ends nothing.
    pub(super) gone_since: Option<f64>,
    /// The host has listed the title on this device at least once. A title Steam starts has
    /// no row until Steam hands it over, so an empty list before that is still a start.
    pub(super) seen: bool,
}

impl Launching {
    /// Whether the host has listed nothing for the title for [`LOCAL_GONE`] since it last
    /// did, or for [`LAUNCH_NO_LEASE`] when it never has; a listing starts the count again.
    fn gone(&mut self, t: f64, listed: bool) -> bool {
        self.seen |= listed;
        self.gone_since = if listed {
            None
        } else {
            self.gone_since.or(Some(t))
        };
        let wait = if self.seen {
            LOCAL_GONE
        } else {
            LAUNCH_NO_LEASE
        };
        self.gone_since.is_some_and(|since| t - since >= wait)
    }
}

/// A title this device's own host started is up. The console draws nothing and holds no pad
/// until the title ends, or until focus comes back after leaving: then `card` offers End
/// game, and the next focus loss lets go again. Focus alone decides nothing; under gamescope
/// it never moves.
pub(crate) struct PlayingHere {
    /// The hold it came from: the host and title it keeps asking after.
    pub(super) hold: Launching,
    /// Focus left the console while the title ran.
    pub(super) left: bool,
    /// Focus came back after leaving: the card is up and the pads are the console's.
    pub(super) card: bool,
}

/// Why the hold is giving up, in one sentence, or `None` while it should keep waiting.
///
/// `state` is the host's own `games[]` word for this title, `None` when the host lists nothing
/// for it at all — which is what a refused launch looks like from here. The touch shell's
/// `launchGaveUp` says the same three sentences, so a report quotes one line whichever shell
/// it came from. `running`, `untracked` and `grace` keep waiting or reveal: those launches worked.
pub(super) fn launch_gave_up(title: &str, state: Option<&str>, elapsed: f64) -> Option<String> {
    match state {
        None if elapsed >= LAUNCH_NO_LEASE => {
            Some(pf_l10n::client::lib_hold_gave_up_not_started(title))
        }
        Some("launching") if elapsed >= LAUNCH_HOLD_MAX => {
            Some(pf_l10n::client::lib_hold_gave_up_slow(title))
        }
        Some("exited") => Some(pf_l10n::client::lib_hold_gave_up_exited(title)),
        _ => None,
    }
}

/// Poll interval for the launch hold, and the retry when an answer never lands.
pub(super) const LAUNCH_POLL: f64 = 1.0;
pub(super) const LAUNCH_POLL_STALL: f64 = 5.0;
/// The host lists nothing for the title: the launch did not resolve
/// (no recipe, launcher missing). The hold says so and waits for the player's press.
/// Three [`LAUNCH_POLL_STALL`] retries, so a lost answer or two cannot end the hold.
pub(super) const LAUNCH_NO_LEASE: f64 = 15.0;
/// A game still `launching`, or `running` without its window, this long is one
/// the player wants to see for themselves — a cold Steam boot with shader work
/// runs to minutes, and the host waits `START_GRACE` (`game::gamelease`) for it.
pub(super) const LAUNCH_HOLD_MAX: f64 = 120.0;
/// A title on this device the host lists no more for this long is gone: three polls at
/// [`LAUNCH_POLL`], so one late answer does not end it.
pub(super) const LOCAL_GONE: f64 = 3.0;

impl Shell {
    pub(super) fn connect_step(&mut self, event: connect::Event) {
        let asking = self.connect.asking();
        let to = match &event {
            connect::Event::Press { intent, .. } => Some(&**intent),
            _ => asking.map(|a| &a.intent),
        };
        let (fp, local) = to.map_or_else(Default::default, |i| (i.fp_hex.clone(), i.local));
        let key = asking.map(|a| a.ask.key.clone());
        let split = self.split.as_ref().filter(|_| !local);
        let around = connect::Around {
            row: self
                .hosts
                .iter()
                .find(|h| Some(h.host_key()) == key.as_deref()),
            others: split.map_or_else(Vec::new, |s| s.others_on(&fp).collect()),
            last: self.profiles.last_pick(&fp),
            field_up: self.field_up,
        };
        let effects = connect::step(&mut self.connect, event, &around);
        if let Some(title) = self.connect.card().and_then(|c| c.title.as_ref()) {
            self.last_connect_title = Some(title.clone());
        }
        self.carry_out(effects);
    }

    /// The connect card for `title`, over an ask still waiting; `None` takes the card down.
    /// It starts as far up as the takeover it follows.
    #[cfg(test)]
    pub(crate) fn set_connecting(&mut self, title: Option<String>) {
        self.connect_step(match title {
            Some(title) => {
                connect::Event::Card(Box::new(Connecting::new(Some(title), self.field_up)))
            }
            None => connect::Event::CardOver,
        });
    }

    /// The session is gone: the dial's takeovers go, and its end goes where core's
    /// `exit_route` sends it for the last dial. An end that is no failure refreshes the shelf
    /// and says the host's reason. A failure says "Couldn't connect" with its sentence, unless
    /// the route reads the profiles again or reopens the unlock prompt. The card's pick goes
    /// only when the route says so. A stream that failed before its first picture while other
    /// sides play offers, in place of the toast, to join one of them
    /// ([`Self::offer_playing_sides`]).
    pub(crate) fn session_ended(&mut self, outcome: ConnectOutcome) {
        self.connect_step(connect::Event::Ended);
        let started = std::mem::take(&mut self.in_stream);
        let failed = matches!(outcome, ConnectOutcome::ConnectFailed(_));
        let (intent, mut attempt, streamed) = match self.dialed.take() {
            Some(d) => (Some(d.intent), d.attempt, d.streamed),
            None => (None, ConnectAttempt::default(), false),
        };
        // The console wakes a host before it dials and arms no wake, so no target is read.
        let route = attempt.on_exit(&HostTarget::default(), &outcome, None);
        let said = outcome.console_banner(None);
        if matches!(
            outcome,
            ConnectOutcome::Ended(_) | ConnectOutcome::Cancelled
        ) {
            return self.session_over(said.as_deref());
        }
        let line = pf_l10n::client::dial_connect_failed(said.unwrap_or_default());
        match (route, intent) {
            (ExitRoute::RedialProfile { .. }, Some(intent)) if !streamed => {
                // The profile the host refused as unknown is read against its list again.
                if let Some(ask) = self.ask_of(&intent) {
                    let intent = Box::new(ConnectIntent {
                        seat: None,
                        ..intent
                    });
                    return self.press(intent, Some(ask), Some(line));
                }
            }
            (ExitRoute::ForgetProfileThen(_), Some(intent)) => {
                if let Some(ask) = self.ask_of(&intent) {
                    self.send_cmd(ConsoleCmd::SetProfile {
                        key: ask.key,
                        profile: None,
                    });
                }
            }
            (ExitRoute::Unlock { error, sent, .. }, Some(intent)) if self.prompts_unlock => {
                let need = (self.listed_row(&intent)).map_or(UnlockNeed::Password, |p| p.unlock);
                if let Gate::Prompt { error } = unlock::after_refusal(need, None, sent, error) {
                    return self.prompt_unlock(intent, error);
                }
            }
            (ExitRoute::Repair(_), intent) => return self.repair(line, intent.as_ref()),
            _ => {}
        }
        let asked = failed && !started && self.offer_playing_sides();
        if !asked {
            self.show_toast_kind(line, ToastKind::Error);
        }
    }

    /// This side's stream failed to start: where other sides play, a question names each, and
    /// its row joins that side ([`Self::join_and_close`]). The streams that play are not touched.
    /// `true` when the question opened: it says the failure, so no toast says it again.
    fn offer_playing_sides(&mut self) -> bool {
        let Some(split) = &self.split else {
            return false;
        };
        let playing: Vec<(pf_client_core::sides::SideId, &str)> = (split.sides.iter())
            .filter(|f| f.side != split.this && f.plays.is_some())
            .filter_map(|f| Some((f.side, crate::screens::map::side_name(f.part)?)))
            .collect();
        if playing.is_empty() {
            return false;
        }
        let ask = crate::screens::prompt::Question::second_stream(&playing);
        let ask = Screen::Prompt(crate::view::Hosted::of(ask));
        self.apply_nav(Nav::Push(Box::new(ask)));
        true
    }

    /// Everyone on this side moves to `side`, then this side closes and its room goes back.
    pub(super) fn join_and_close(&mut self, side: pf_client_core::sides::SideId) {
        self.join_side(side);
        if let Some(split) = &self.split {
            let close = pf_client_core::sides::MapAction::Close(split.this);
            self.map_actions.push_back(close);
        }
    }

    /// A dial the host refused under the pin this console holds for it: `line` toasts, and
    /// the host's card, when the rows list it, opens Pair with the PIN alone. A host the rows
    /// don't list (a link, a typed address) keeps the toast alone.
    fn repair(&mut self, line: String, intent: Option<&ConnectIntent>) {
        self.show_toast_kind(line, ToastKind::Error);
        let row = intent.and_then(|i| {
            (self.hosts.iter()).find(|h| !h.fp_hex.is_empty() && h.fp_hex == i.fp_hex)
        });
        if let Some(row) = row {
            use crate::screens::pair::{Offer, Pair};
            let pair = Pair::new(row, &self.device.name, Offer::PinOnly);
            let screen = Screen::Pair(crate::view::Hosted::of(pair));
            self.apply_nav(Nav::Push(Box::new(screen)));
        }
    }

    /// The profile check a connect to `intent`'s host makes, as its card stands now. `None`: a
    /// connect there does not ask.
    fn ask_of(&self, intent: &ConnectIntent) -> Option<ProfileAsk> {
        let row = (self.hosts.iter()).find(|h| !h.fp_hex.is_empty() && h.fp_hex == intent.fp_hex);
        row.and_then(ProfileAsk::of)
            .filter(|_| self.profiles.asks())
    }

    /// The connect card is up over a stream the host answered, before its first picture.
    pub(super) fn card_over_stream(&self) -> bool {
        self.connect.card().is_some() && self.dialed.as_ref().is_some_and(|d| d.streamed)
    }

    /// What this console's stream plays, for the other sides: [`Self::dialed_plays`] from the
    /// host's answer to the stream's end. The run loop tells the sides at the answer, while the
    /// connect card is still up, and not again at the first picture.
    #[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
    pub(crate) fn plays(&self) -> Option<crate::Plays> {
        self.dialed_plays()
            .filter(|_| self.dialed.as_ref().is_some_and(|d| d.streamed))
    }

    /// What this console dialed, for the map and the mixer: the host's name as listed, the
    /// game when the dial launched one, the profile it plays as. `None` with no dial.
    #[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
    pub(crate) fn dialed_plays(&self) -> Option<crate::Plays> {
        let intent = &self.dialed.as_ref()?.intent;
        let listed = self.hosts.iter().find(|h| h.fp_hex == intent.fp_hex);
        Some(crate::Plays {
            host: listed.map_or_else(|| intent.title.clone(), |h| h.name.clone()),
            game: intent.launch.as_ref().map(|_| intent.title.clone()),
            profile: (intent.seat.as_ref()).map(|s| s.row.display_name.clone()),
            fp_hex: intent.fp_hex.clone(),
            profile_id: intent.profile.clone(),
        })
    }

    /// Instead of dialing a host another side plays on, everyone on this side moves to `side`:
    /// the run loop carries each move out as the map's.
    pub(super) fn join_side(&mut self, side: pf_client_core::sides::SideId) {
        use pf_client_core::sides::{MapAction, Who};
        self.connect = Connect::Idle;
        let Some(split) = &self.split else {
            return;
        };
        let here = split.sides.iter().find(|f| f.side == split.this);
        let Some(here) = here else {
            return;
        };
        let pads = here.pads.iter().map(|&pad| Who::Pad(pad));
        let who: Vec<Who> = pads.chain(here.keyboard.then_some(Who::Keyboard)).collect();
        (self.map_actions).extend(who.into_iter().map(|who| MapAction::Move(who, side)));
    }

    /// The profile this side's call to host `fp` names (`as`): the one its stream dialed as on
    /// `fp`, while the screen is split ([`pf_client_core::sides::seat_profile`]).
    pub(super) fn seat_profile(&self, fp: &str) -> Option<String> {
        let sides = self.split.as_ref().map_or(1, |s| s.sides.len());
        let intent = (self.dialed.as_ref())
            .filter(|_| self.in_stream)
            .map(|d| &d.intent);
        let plays = intent.map(|i| (i.fp_hex.as_str(), i.profile.as_deref()));
        pf_client_core::sides::seat_profile(sides, plays, fp).map(str::to_string)
    }

    /// The stream's first picture is up: the connect card goes. A launch hold stays over the
    /// stream until its game is up.
    pub(crate) fn first_picture(&mut self) {
        self.start = None;
        if self.pictures && self.connect.card().is_some() {
            self.connect_step(connect::Event::CardOver);
            self.in_stream = true;
        }
    }

    /// The host answered. The connect card goes, or with [`Shell::pictures`] stays until the
    /// first picture; a launch hold stays over the stream until its game is up.
    pub(crate) fn session_streaming(&mut self) {
        if let Some(d) = &mut self.dialed {
            d.attempt.on_ready();
            d.streamed = true;
        }
        if self.pictures && self.connect.card().is_some() {
            return;
        }
        self.connect_step(connect::Event::CardOver);
        let t = self.t();
        let reads = self.library.status_gen();
        let Some(l) = self.connect.launching_mut() else {
            self.in_stream = true;
            return;
        };
        l.connected = true;
        // The host has no lease to report until the session that launched the title
        // exists, so the "never listed it" clock only starts making sense here — and a read
        // taken before it, while the files downloaded, is not this session's answer.
        l.since = t;
        l.base_gen = reads;
        l.last_poll = t - LAUNCH_POLL_STALL;
        l.download = None;
        self.in_stream = false;
    }

    /// The hold for a launched title, or `None` when there is nothing to wait for: a launcher
    /// tile (the host never tracks those), or a title the shelf no longer lists.
    ///
    /// Every platform, not just the desktop. The console is the launch screen wherever it is
    /// the launcher — a host that has a stream view of its own waits for
    /// [`OverlayAction::ShowStream`] before switching to it, rather than drawing a second
    /// launch screen of its own on top of this one.
    fn launch_hold(&self, host: LaunchHost, from: Rect) -> Option<Launching> {
        let snap = self.library.snapshot();
        let g = snap.games.iter().find(|g| g.id == host.id)?;
        if g.launcher {
            return None;
        }
        let year = g.year.map(|y| y.to_string());
        let facts = [
            g.platform.as_deref(),
            year.as_deref(),
            Some(crate::library::store_label(&g.store)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        let t = self.t();
        let reads = self.library.status_gen();
        Some(Launching {
            host,
            title: g.title.clone(),
            facts,
            host_line: (g.overrides.as_ref())
                .and_then(pf_client_core::library::host_line)
                .unwrap_or_default(),
            developer: g.developer.clone().unwrap_or_default(),
            genres: g.genres.join(" \u{b7} "),
            appear: 0.0,
            ground: self.field_up,
            flight: Spring::rest(0.0),
            // Under a field already up no tile is seen for the cover to leave.
            from: if self.field_up > 0.0 {
                Rect::default()
            } else {
                from
            },
            connected: false,
            since: t,
            // The first poll goes out on the next frame.
            last_poll: t - LAUNCH_POLL_STALL,
            base_gen: reads,
            poll_gen: reads,
            window_wait: false,
            download: None,
            failed: None,
            local: false,
            gone_since: None,
            seen: false,
        })
    }

    /// Drop the hold and let the stream through.
    pub(super) fn reveal_stream(&mut self) {
        self.connect = Connect::Idle;
        self.in_stream = true;
        // Hosts that swap to a stream view of their own have been holding the session since
        // the dial landed; this is what releases it. A host that composites this console over
        // its stream ignores it.
        self.actions.push_back(OverlayAction::ShowStream);
    }

    /// One frame of the launch hold: the host's own refusal ends it at once; else reveal when
    /// the host has answered on a row that is not `plane: local`, or when it never will, and
    /// keep the poll going meanwhile. A launch on this device, held or watched, and a title
    /// playing here, tick on their own.
    pub(super) fn tick_launch(&mut self) {
        let t = self.t();
        let reads = self.library.status_gen();
        // Taken with no hold up too, so a late one never lands on the next launch.
        let refused = self.console.take_launch_refused();
        let answer = self.console.take_local_launch();
        if self.connect.playing_here().is_some() {
            return self.tick_playing_here(t, reads);
        }
        if let Some(l) = self.connect.here() {
            if l.failed.is_none() {
                self.tick_local(t, reads, answer);
            }
            return;
        }
        let Some(l) = self.connect.launching() else {
            // A launch on this device with nothing waiting on it to say why it didn't start.
            if let Some(why) = answer.and_then(|a| a.refusal()) {
                self.show_toast_kind(why, ToastKind::Error);
            }
            return;
        };
        if l.failed.is_some() {
            return;
        }
        if let Some(why) = refused {
            if let Some(l) = self.connect.launching_mut() {
                l.failed = Some(why);
            }
            return;
        }
        let fresh = reads > l.base_gen;
        let download = fresh
            .then(|| self.library.launch_download(&l.host.id))
            .flatten();
        // Before the dial lands the host may be fetching the title's files: the only thing to
        // read is how far they are. The lease is the SESSION's, so a title that was already up
        // would otherwise read as "running" and reveal a stream that does not exist.
        if !l.connected {
            if let Some(l) = self.connect.launching_mut() {
                l.download = download.filter(|d| d.live());
            }
            self.poll_launch(t, reads);
            return;
        }
        let state = fresh
            .then(|| self.library.launch_state(&l.host.id, false))
            .flatten();
        let elapsed = t - l.since;
        let window_wait = matches!(&state, Some((s, true)) if s == "running");
        let word = state.as_ref().map(|(s, _)| s.as_str());
        // A launch that produced no game ends with a sentence, not by sliding away: a bare
        // desktop reads the same whether the host refused it or the game is merely slow. A
        // download that stopped is that sentence, at once.
        let stopped = word
            .is_none()
            .then(|| download.and_then(|d| d.stopped(&l.title)))
            .flatten();
        if let Some(why) = stopped.or_else(|| launch_gave_up(&l.title, word, elapsed)) {
            if let Some(l) = self.connect.launching_mut() {
                l.failed = Some(why);
            }
            return;
        }
        let done = match word {
            // Both handled above, once they run out of patience.
            Some("launching") => false,
            // A Proton prefix or a splash can sit behind a running process for a minute.
            Some("running") if window_wait => elapsed >= LAUNCH_HOLD_MAX,
            // window, running, untracked, grace: the host has said all it will.
            Some(_) => true,
            None => false,
        };
        if done {
            self.reveal_stream();
            return;
        }
        self.poll_launch(t, reads);
        if let Some(l) = self.connect.launching_mut() {
            l.window_wait = window_wait;
        }
    }

    /// One frame of a launch on this device, held or watched, reading the title's
    /// `plane: local` row. The host's answer stands in for the dial; then `running` or `window`
    /// lets go of the screen, `exited` or a row gone ([`Launching::gone`]) ends the wait, and
    /// a refusal or an outcome is said ([`Self::local_failed`]). A live download keeps it
    /// waiting with no cap.
    fn tick_local(&mut self, t: f64, reads: u64, answer: Option<LocalLaunch>) {
        if let Some(answer) = answer {
            if let Some(why) = answer.refusal() {
                return self.local_failed(why);
            }
            if let Some(l) = self.connect.here_mut() {
                l.connected = true;
                l.since = t;
                l.base_gen = reads;
                l.last_poll = t - LAUNCH_POLL_STALL;
            }
        }
        let Some(l) = self.connect.here() else {
            return;
        };
        let fresh = reads > l.base_gen;
        let asked = fresh && l.connected;
        let id = &l.host.id;
        let row = asked.then(|| self.library.launch_state(id, true)).flatten();
        let outcome = asked.then(|| self.library.launch_outcome(id)).flatten();
        let download = fresh.then(|| self.library.launch_download(id)).flatten();
        let word = row.as_ref().map(|(s, _)| s.as_str());
        let window_wait = matches!(&row, Some((s, true)) if s == "running");
        let live = download.as_ref().is_some_and(|d| d.live());
        let elapsed = t - l.since;
        // The host's outcome, else a download that stopped, else a start too slow to wait out.
        let failed = (outcome.map(|o| o.line(&l.title)))
            .or_else(|| (download.as_ref()?.stopped(&l.title)).filter(|_| word.is_none()))
            .or_else(|| {
                let slow = word.filter(|w| *w == "launching" && !live);
                slow.and_then(|w| launch_gave_up(&l.title, Some(w), elapsed))
            });
        if let Some(why) = failed {
            return self.local_failed(why);
        }
        let listed = word.is_some() || live;
        let gone = asked && (self.connect.here_mut()).is_some_and(|l| l.gone(t, listed));
        match word {
            Some("exited") => return self.back_to_shelf(),
            None if gone => return self.back_to_shelf(),
            Some("running") if window_wait && elapsed < LAUNCH_HOLD_MAX => {}
            Some("launching") | None => {}
            Some(_) => return self.play_here(),
        }
        self.poll_launch(t, reads);
        if let Some(l) = self.connect.here_mut() {
            l.window_wait = window_wait;
            if fresh {
                l.download = download.filter(|d| d.live());
            }
        }
    }

    /// A launch on this device that did not happen: the hold keeps the screen and says why;
    /// a watch says it as a toast and ends.
    fn local_failed(&mut self, why: String) {
        match &mut self.connect {
            Connect::Launching(l) => l.failed = Some(why),
            Connect::Watching(_) => {
                self.connect = Connect::Idle;
                self.show_toast_kind(why, ToastKind::Error);
            }
            _ => {}
        }
    }

    /// The hold or the watch becomes the title playing here: the console lets go.
    fn play_here(&mut self) {
        if let Connect::Launching(hold) | Connect::Watching(hold) =
            std::mem::take(&mut self.connect)
        {
            self.connect = Connect::PlayingHere(PlayingHere {
                hold,
                left: false,
                card: false,
            });
        }
    }

    /// The title on this device is gone, or never came: nothing waits on it, and the shelf
    /// asks the host what it has up now.
    fn back_to_shelf(&mut self) {
        let host = match std::mem::take(&mut self.connect) {
            Connect::Launching(l) | Connect::Watching(l) => l.host,
            Connect::PlayingHere(p) => p.hold.host,
            other => return self.connect = other,
        };
        self.bus.send(ConsoleCmd::RefreshRunning {
            addr: host.addr,
            mgmt: host.mgmt,
            fp_hex: host.fp_hex,
        });
    }

    /// While a title plays here: `exited` on its `plane: local` row, or the row gone for
    /// [`LOCAL_GONE`], brings the console back on its shelf, saying the outcome when the host
    /// gave one.
    fn tick_playing_here(&mut self, t: f64, reads: u64) {
        let Some(p) = self.connect.playing_here() else {
            return;
        };
        if reads > p.hold.base_gen {
            let id = &p.hold.host.id;
            let word = self.library.launch_state(id, true).map(|(s, _)| s);
            let said = (self.library.launch_outcome(id)).map(|o| o.line(&p.hold.title));
            let gone =
                (self.connect.playing_here_mut()).is_some_and(|p| p.hold.gone(t, word.is_some()));
            if word.as_deref() == Some("exited") || gone {
                if let Some(said) = said {
                    self.show_toast_kind(said, ToastKind::Error);
                }
                return self.back_to_shelf();
            }
        }
        self.poll_launch(t, reads);
    }

    /// Ask the host again once the last answer landed, or once it is overdue.
    fn poll_launch(&mut self, t: f64, reads: u64) {
        let Some(l) = self.connect.polling() else {
            return;
        };
        let waited = t - l.last_poll;
        if (reads != l.poll_gen && waited >= LAUNCH_POLL) || waited >= LAUNCH_POLL_STALL {
            l.last_poll = t;
            l.poll_gen = reads;
            let poll = ConsoleCmd::RefreshRunning {
                addr: l.host.addr.clone(),
                mgmt: l.host.mgmt,
                fp_hex: l.host.fp_hex.clone(),
            };
            self.bus.send(poll);
        }
    }

    /// A title dialed before its shelf listed it gets its hold once the shelf does, while the
    /// dial is still out. A launcher tile never does.
    pub(super) fn hold_once_listed(&mut self) {
        let read = self.library.generation();
        let Connect::Connecting(Connecting {
            unlisted: Some((host, last)),
            ..
        }) = &mut self.connect
        else {
            return;
        };
        if std::mem::replace(last, read) == read {
            return;
        }
        let host = host.clone();
        if let Some(hold) = self.launch_hold(host, Rect::default()) {
            self.connect = Connect::Launching(hold);
        }
    }

    /// The stream ended without a failure. The shelf re-reads the running set
    /// (`core/status.rs`), because the host may still be closing the title they quit. The catalog is left alone: a re-fetch would swap the shelf for a spinner.
    fn session_over(&mut self, reason: Option<&str>) {
        self.connect_step(connect::Event::Ended);
        self.in_stream = false;
        self.status_step(crate::core::status::Event::StreamEnded);
        if let Some(reason) = reason {
            self.show_toast(pf_l10n::client::ended_with_reason(reason));
        }
        let stalled = std::mem::take(&mut self.scan_stalled);
        if stalled && crate::screens::settings::rows::wifi_lock_asks(&self.device, &self.settings) {
            let ask = crate::view::Hosted::of(crate::screens::prompt::Question::wifi_lock());
            self.apply_nav(Nav::Push(Box::new(Screen::Prompt(ask))));
        }
    }

    /// The host holds the dial with `Pending`: the card says "Waiting for approval", or, for a
    /// dial that carries an unlock, that the profile's desktop is starting.
    pub(crate) fn session_awaiting_approval(&mut self) {
        let starting = (self.dialed.as_ref())
            .filter(|d| d.attempt.on_pending() == Pending::Starting)
            .map(|d| unlock::starting_line(&self.host_name(&d.intent)));
        self.connect_step(connect::Event::Held(starting));
    }

    /// Client is redialing on its own (codec fallback). Raise the connecting
    /// modal: nothing sends `Launch` for this retry, so without it the shell
    /// is not streaming, not connecting, and a live pump is behind the
    /// console — A would launch a second session. Back → `CancelConnect`.
    ///
    /// `appear = 1.0`: the retry follows a live stream; fading in is a flash.
    pub(crate) fn session_reconnecting(&mut self, msg: &str) {
        self.in_stream = false;
        self.connect_step(connect::Event::Ended);
        // The last connect card's title: `None` before the first, and an earlier connect's after a
        // launch that took the hold, which raises no card. `--connect` has no console.
        let card = Connecting::new(self.last_connect_title.clone(), 1.0);
        self.connect_step(connect::Event::Card(Box::new(card)));
        self.show_toast(msg.to_string());
    }

    /// A connect no press raised, as a start entry's or a link's: its takeover is whole on
    /// the next frame, and the screen under it is never seen.
    pub(crate) fn start_connect_covered(&mut self, intent: ConnectIntent) {
        self.field_up = 1.0;
        self.start_connect(intent);
    }

    /// Every connect starts here (`core/connect.rs`). One whose host's profiles this console reads
    /// asks first; an ask starts a connect whose dial is no retry.
    pub(crate) fn start_connect(&mut self, mut intent: ConnectIntent) {
        let ask = intent.ask.take().filter(|_| self.profiles.asks());
        self.press(Box::new(intent), ask, None);
    }

    fn press(
        &mut self,
        intent: Box<ConnectIntent>,
        ask: Option<ProfileAsk>,
        relist: Option<String>,
    ) {
        self.retry &= ask.is_none();
        self.connect_step(connect::Event::Press {
            intent,
            ask,
            relist,
        });
    }

    pub(super) fn open_picker(&mut self, p: connect::Pick) {
        use crate::screens::profiles::ProfilesScreen;
        let screen = ProfilesScreen::before(p.intent, p.ask, p.listed, p.gone, p.lead);
        let screen = Screen::Profiles(crate::view::Hosted::of(screen));
        self.apply_nav(Nav::Push(Box::new(screen)));
    }

    /// Ask `host` for its profiles on the shell's own account, so its card and its shelf can
    /// offer who plays. One ask per host at a time; an ask already waited on covers it.
    pub(super) fn ask_profiles(&mut self, host: &HostRow) {
        let fp = &host.fp_hex;
        if !self.profiles.asks() || !host.paired || fp.is_empty() || self.waits_on_profiles(fp) {
            return;
        }
        if self.profiles.ask(fp) {
            self.bus.send(ConsoleCmd::FetchProfiles {
                addr: host.addr.clone(),
                mgmt: host.mgmt_port,
                fp_hex: fp.clone(),
            });
        }
    }

    /// Asks for the pictures that a paired host shows and nobody has asked for.
    pub(super) fn ask_pictures(&mut self) {
        if !self.profiles.asks() {
            return;
        }
        for h in self.hosts.iter().filter(|h| h.paired) {
            for url in self.profiles.pictures_to_ask(h) {
                self.bus.send(ConsoleCmd::FetchAvatar {
                    addr: h.addr.clone(),
                    mgmt: h.mgmt_port,
                    fp_hex: h.fp_hex.clone(),
                    url,
                });
            }
        }
    }

    /// A connect, a seat wait or the screen on top takes `fp`'s next answer.
    pub(super) fn waits_on_profiles(&self, fp: &str) -> bool {
        self.connect.waits_on_profiles(fp)
            || matches!(self.stack.last(), Some(Screen::Profiles(p)) if p.waiting() && p.fp_hex() == fp)
    }

    /// Who plays is settled: the picked profile's seat decides the dial (`core/seat.rs`).
    pub(super) fn dial_when_seated(&mut self, intent: ConnectIntent) {
        self.seat_step(seat::Event::Picked {
            intent: Box::new(intent),
            field_up: self.field_up,
        });
    }

    pub(super) fn seat_step(&mut self, event: seat::Event) {
        let effects = seat::step(&mut self.connect, event, self.prompts_unlock);
        self.carry_out(effects);
    }

    /// The prompt for `intent`'s profile, `error` under its field: its PIN where its box lists
    /// it locked, else its password.
    pub(super) fn prompt_unlock(&mut self, intent: ConnectIntent, error: Option<String>) {
        let id = intent.profile.clone().unwrap_or_default();
        let row = self.listed_row(&intent);
        let pin = row.is_some_and(|p| p.unlock.pin());
        let name = row
            .map(|p| p.display_name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(id);
        let host = self.host_name(&intent);
        let ask = crate::screens::unlock::Unlock::new(intent, (name, host), pin, error);
        let ask = Screen::Unlock(crate::view::Hosted::of(ask));
        self.apply_nav(Nav::Push(Box::new(ask)));
    }

    /// The profile `intent` names, as its box last listed it.
    fn listed_row(&self, intent: &ConnectIntent) -> Option<&ListedProfile> {
        let id = intent.profile.as_deref()?;
        let listed = self.profiles.listed(&intent.fp_hex)?;
        listed.iter().find(|p| p.id == id)
    }

    /// The card's name for the host `intent` dials, else its title.
    fn host_name(&self, intent: &ConnectIntent) -> String {
        (self.hosts.iter())
            .find(|h| !h.fp_hex.is_empty() && h.fp_hex == intent.fp_hex)
            .map_or_else(|| intent.title.clone(), |h| h.name.clone())
    }

    /// The `Launch`, with `unlock` held for the host to take. Only the first dial carries one.
    /// The dial is kept as [`Dialed`], which its end is read against. This device's own host
    /// is never dialed: its title starts there ([`Self::launch_here`]).
    pub(super) fn dial(&mut self, intent: ConnectIntent, unlock: Option<ProfileUnlock>) {
        if intent.local {
            return self.launch_here(intent);
        }
        if let Some(id) = &intent.profile {
            self.profiles.note_pick(&intent.fp_hex, id);
        }
        let mut attempt = ConnectAttempt::default();
        let (profile, retry) = (intent.profile.as_deref(), std::mem::take(&mut self.retry));
        attempt.dial(false, profile, retry, unlock.is_some());
        self.dialed = Some(Dialed {
            intent: intent.clone(),
            attempt,
            streamed: false,
        });
        if self.prompts_unlock {
            self.console.put_unlock(unlock);
        }
        let at = self.launch_from(&intent);
        match (at.clone()).and_then(|(host, from)| self.launch_hold(host, from)) {
            Some(hold) => self.connect = Connect::Launching(hold),
            None => {
                let read = self.library.generation();
                let mut card = Connecting::new(Some(intent.title.clone()), self.field_up);
                card.unlisted = at.map(|(host, _)| (host, read));
                self.connect_step(connect::Event::Card(Box::new(card)));
            }
        }
        self.actions.push_back(OverlayAction::Launch {
            addr: intent.addr,
            port: intent.port,
            fp_hex: intent.fp_hex,
            launch: intent.launch,
            title: intent.title,
            preset: intent.preset,
            profile: intent.profile,
        });
    }

    /// Where a title launched off a shelf is asked after, and the tile its cover leaves: the
    /// shelf knows the host's management port and where it drew the tile. A picker or a
    /// prompt on top is leaving: its shelf is under it.
    fn launch_from(&self, intent: &ConnectIntent) -> Option<(LaunchHost, Rect)> {
        let id = intent.launch.as_ref()?;
        let screen = (self.stack.iter().rev())
            .find(|s| !matches!(s, Screen::Profiles(_) | Screen::Unlock(_)))?;
        let lib = screen.shelf()?;
        let host = LaunchHost {
            id: id.clone(),
            addr: intent.addr.clone(),
            mgmt: lib.host_mgmt_port(),
            fp_hex: intent.fp_hex.clone(),
        };
        Some((host, screen.tile_rect(id)))
    }

    /// Ask this device's own host to start `intent`'s title, under the hold. Nothing dials. A
    /// title off no shelf holds from where it stands; one with no title has nothing to start.
    /// The launch replaces any watch left by an earlier one.
    fn launch_here(&mut self, intent: ConnectIntent) {
        let Some(app_id) = intent.launch.clone() else {
            let line = pf_l10n::client::error_local_nothing_to_stream();
            return self.show_toast_kind(line.into(), ToastKind::Error);
        };
        let (host, from) = self.launch_from(&intent).unwrap_or_else(|| {
            let row = (self.hosts.iter()).find(|h| h.fp_hex == intent.fp_hex);
            let host = LaunchHost {
                id: app_id.clone(),
                addr: intent.addr.clone(),
                mgmt: row.map_or(pf_client_core::library::DEFAULT_MGMT_PORT, |h| h.mgmt_port),
                fp_hex: intent.fp_hex.clone(),
            };
            (host, Rect::default())
        });
        // An answer left from an earlier launch is not this one's.
        self.console.take_local_launch();
        self.bus.send(ConsoleCmd::LaunchLocal {
            mgmt: host.mgmt,
            port: intent.port,
            fp_hex: intent.fp_hex,
            app_id,
        });
        self.connect = match self.launch_hold(host, from) {
            Some(hold) => Connect::Launching(Launching {
                local: true,
                ..hold
            }),
            None => Connect::Idle,
        };
    }
}

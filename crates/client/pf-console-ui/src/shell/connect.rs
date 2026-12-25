//! The connect pipeline: a press on a host or a game, the profile and seat checks before
//! the dial, the connecting card, and the launch hold until the game is up.

use super::{Shell, Takeover, ToastKind};
use crate::anim::Spring;
use crate::model::{ConsoleCmd, HostRow, ProfilesAnswer, SeatWake};
use crate::screens::{ConnectIntent, Nav, ProfileAsk, Screen, Seated};
use pf_client_core::connect::{ConnectAttempt, ConnectOutcome, ExitRoute, HostTarget};
use pf_client_core::console::OverlayAction;
use pf_client_core::library::LocalLaunch;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::profiles::{
    self, seat_gate, Ask, ListedProfile, ProfilePick, Relisted, SeatGate, UnlockNeed,
};
use pf_client_core::trust::KnownHost;
use pf_client_core::unlock::{self, Gate, Pending};
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use skia_safe::Rect;

/// One connect from the press to the stream, one phase at a time.
#[derive(Default)]
pub(super) enum Connect {
    #[default]
    Idle,
    /// Waiting on the box's profile list; `card` is the connect card a slow list puts up.
    Asking {
        ask: Box<Asking>,
        card: Option<Connecting>,
    },
    SeatWait(SeatWait),
    /// Dialed, until the stream or a failure.
    Connecting(Connecting),
    /// Dialed for a title: the hold stays up over the stream until the game is. On this
    /// device's own host nothing dials: the host's answer stands in for the dial.
    Launching(Launching),
    /// A launch on this device whose hold Back took down: still asked after, with nothing on
    /// screen, until the title is up, refused or gone.
    Watching(Launching),
    /// A title this device's own host started is up.
    PlayingHere(PlayingHere),
}

impl Connect {
    /// The takeover this phase raises.
    pub(super) fn takeover(&self) -> Option<Takeover> {
        match self {
            Connect::Idle | Connect::Watching(_) => None,
            Connect::Asking { .. } => Some(Takeover::Asking),
            Connect::SeatWait(_) => Some(Takeover::SeatWait),
            Connect::Connecting(_) => Some(Takeover::Connecting),
            Connect::Launching(_) => Some(Takeover::Launching),
            Connect::PlayingHere(_) => Some(Takeover::PlayingHere),
        }
    }

    /// The connect card on screen: the dial's, or a slow ask's.
    pub(super) fn card(&self) -> Option<&Connecting> {
        match self {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
            _ => None,
        }
    }

    pub(super) fn card_mut(&mut self) -> Option<&mut Connecting> {
        match self {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
            _ => None,
        }
    }

    /// Up over an ask, else in place of whatever phase there was.
    fn show_card(&mut self, c: Connecting) {
        match self {
            Connect::Asking { card, .. } => *card = Some(c),
            _ => *self = Connect::Connecting(c),
        }
    }

    /// The card goes; an ask under it keeps waiting.
    fn drop_card(&mut self) {
        match self {
            Connect::Connecting(_) => *self = Connect::Idle,
            Connect::Asking { card, .. } => *card = None,
            _ => {}
        }
    }

    /// The dial's takeovers go. An ask or a seat wait comes before any dial and stays.
    fn end_dial(&mut self) {
        self.drop_card();
        if matches!(self, Connect::Launching(_)) {
            *self = Connect::Idle;
        }
    }

    pub(super) fn asking(&self) -> Option<&Asking> {
        match self {
            Connect::Asking { ask, .. } => Some(ask),
            _ => None,
        }
    }

    pub(super) fn seat_wait(&self) -> Option<&SeatWait> {
        match self {
            Connect::SeatWait(w) => Some(w),
            _ => None,
        }
    }

    pub(super) fn launching(&self) -> Option<&Launching> {
        match self {
            Connect::Launching(l) => Some(l),
            _ => None,
        }
    }

    pub(super) fn launching_mut(&mut self) -> Option<&mut Launching> {
        match self {
            Connect::Launching(l) => Some(l),
            _ => None,
        }
    }

    pub(super) fn playing_here(&self) -> Option<&PlayingHere> {
        match self {
            Connect::PlayingHere(p) => Some(p),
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

/// A connect waiting on its box's profile list (§10.1) before it dials.
pub(super) struct Asking {
    pub(super) intent: ConnectIntent,
    pub(super) ask: ProfileAsk,
    pub(super) since: f64,
    /// The ask reads the list again for the profile the host just refused as unknown; this
    /// is the refusal's line, said when the list can't settle it.
    pub(super) relist: Option<String>,
}

/// Seconds a connect waits for the profile list before it dials with the remembered pick.
/// Long enough for a slow box to answer, short enough that a dead one does not hold the press.
pub(super) const PROFILES_WAIT: f64 = 3.0;
/// A list slower than this puts the connect card up; a fast one shows nothing.
pub(super) const ASKING_CARD_AFTER: f64 = 0.25;

/// A connect waiting for its profile's seat to come up (§9.2). There is no timeout: Back is
/// the way out.
pub(super) struct SeatWait {
    pub(super) intent: ConnectIntent,
    pub(super) mgmt: u16,
    /// The profile's id and name, for the poll and the title.
    pub(super) id: String,
    pub(super) name: String,
    /// The progress line the host last gave.
    pub(super) detail: Option<String>,
    /// When the list was last asked for.
    pub(super) polled: f64,
    /// Takeover fade-in, 0 → 1.
    pub(super) appear: f64,
}

/// [`pf_client_core::profiles::SEAT_POLL`] on this file's seconds clock.
pub(super) const SEAT_POLL: f64 = pf_client_core::profiles::SEAT_POLL.as_secs_f64();

pub(super) struct Connecting {
    /// The host's name; `None` for a redial no connect raised, which the card words without it.
    pub(super) title: Option<String>,
    pub(super) appear: f64,
    /// The host is asking its operator about this device, and the connect waits on that
    /// answer: the card says "Waiting for approval", not "Connecting".
    pub(super) approval: bool,
    /// The host holds a dial that carries an unlock while the profile's desktop starts: this
    /// progress line instead of the approval wait.
    pub(super) starting: Option<String>,
    /// The title this card dials for while its shelf does not list it, and the catalog
    /// generation last read: once listed, the title's hold takes the card's place.
    pub(super) unlisted: Option<(LaunchHost, u64)>,
}

/// Where the launch hold asks after its title: the shelf's host, on the
/// management lane the shelf already reads `/status` from.
#[derive(Clone)]
pub(super) struct LaunchHost {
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
pub(super) struct Launching {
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
pub(super) struct PlayingHere {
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
    /// The connect card for `title`, over an ask still waiting; `None` takes the card down.
    /// It starts as far up as the takeover it follows.
    pub(crate) fn set_connecting(&mut self, title: Option<String>) {
        match title {
            Some(title) => {
                self.last_connect_title = Some(title.clone());
                self.connect.show_card(Connecting {
                    title: Some(title),
                    appear: self.field_up,
                    approval: false,
                    starting: None,
                    unlisted: None,
                })
            }
            None => self.connect.drop_card(),
        }
    }

    /// The session is gone: the dial's takeovers go, and its end goes where core's
    /// `exit_route` sends it for the last dial. An end that is no failure refreshes the shelf
    /// and says the host's reason. A failure says "Couldn't connect" with its sentence, unless
    /// the route reads the profiles again or reopens the unlock prompt. The card's pick goes
    /// only when the route says so. A stream that failed before its first picture while other
    /// sides play offers, in place of the toast, to join one of them
    /// ([`Self::offer_playing_sides`]).
    pub(crate) fn session_ended(&mut self, outcome: ConnectOutcome) {
        self.connect.end_dial();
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
        let line = match &outcome {
            // It says what to do on its own.
            ConnectOutcome::JoinFailed { msg, .. } => msg.clone(),
            _ => pf_l10n::client::dial_connect_failed(said.unwrap_or_default()),
        };
        match (route, intent) {
            (ExitRoute::RedialProfile { .. }, Some(intent)) if !streamed => {
                if let Some(ask) = self.ask_of(&intent) {
                    let intent = ConnectIntent {
                        seat: None,
                        ask: Some(ask),
                        ..intent
                    };
                    return self.ask_again(intent, line);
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
        let ask = crate::screens::prompt::PromptScreen::second_stream(&playing);
        self.apply_nav(Nav::Push(Box::new(Screen::Prompt(ask))));
        self.cue(MenuPulse::Fail);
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
            use crate::screens::pair::{Offer, PairScreen};
            let screen = PairScreen::new(row, &self.device.name, Offer::PinOnly);
            self.apply_nav(Nav::Push(Box::new(Screen::Pair(screen))));
        }
    }

    /// The profile check a connect to `intent`'s host makes, as its card stands now. `None`: a
    /// connect there does not ask.
    fn ask_of(&self, intent: &ConnectIntent) -> Option<ProfileAsk> {
        let row = (self.hosts.iter()).find(|h| !h.fp_hex.is_empty() && h.fp_hex == intent.fp_hex);
        row.and_then(ProfileAsk::of)
            .filter(|_| self.profiles.asks())
    }

    /// Read `intent`'s list again for the profile the host refused as unknown, `line` the
    /// refusal's. The dial that follows is the one retry.
    fn ask_again(&mut self, intent: ConnectIntent, line: String) {
        self.start_connect(intent);
        self.retry = true;
        if let Connect::Asking { ask, .. } = &mut self.connect {
            ask.relist = Some(line);
        }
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

    /// The first other side that streams from `intent`'s host. A launch on this device's own
    /// host dials nothing, so it has none.
    fn side_on(&self, intent: &ConnectIntent) -> Option<pf_client_core::sides::SideId> {
        let mut on = self.split.as_ref()?.others_on(&intent.fp_hex);
        on.next().map(|(side, _)| side).filter(|_| !intent.local)
    }

    /// Instead of dialing a host another side plays on, everyone on this side moves to `side`:
    /// the run loop carries each move out as the map's.
    fn join_side(&mut self, side: pf_client_core::sides::SideId) {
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
            self.connect.drop_card();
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
        self.connect.drop_card();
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
            return self.cue(MenuPulse::Fail);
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
            return self.cue(MenuPulse::Fail);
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
            Connect::Launching(l) => {
                l.failed = Some(why);
                self.cue(MenuPulse::Fail);
            }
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

    /// The stream ended without a failure. The shelf re-reads the running set now and for
    /// [`super::AFTER_STREAM`] after, because the host may still be closing the title they
    /// quit. The catalog is left alone: a re-fetch would swap the shelf for a spinner.
    fn session_over(&mut self, reason: Option<&str>) {
        self.connect.end_dial();
        self.in_stream = false;
        self.status_polled = f64::NEG_INFINITY;
        self.status_until = self.t() + super::AFTER_STREAM;
        if let Some(reason) = reason {
            self.show_toast(pf_l10n::client::ended_with_reason(reason));
        }
        let stalled = std::mem::take(&mut self.scan_stalled);
        if stalled && crate::screens::settings::rows::wifi_lock_asks(&self.device, &self.settings) {
            let ask = crate::screens::prompt::PromptScreen::wifi_lock();
            self.apply_nav(Nav::Push(Box::new(Screen::Prompt(ask))));
        }
    }

    /// The host holds the dial with `Pending`: the card says "Waiting for approval", or, for a
    /// dial that carries an unlock, that the profile's desktop is starting.
    pub(crate) fn session_awaiting_approval(&mut self) {
        let starting = (self.dialed.as_ref())
            .filter(|d| d.attempt.on_pending() == Pending::Starting)
            .map(|d| unlock::starting_line(&self.host_name(&d.intent)));
        let Some(c) = self.connect.card_mut() else {
            return;
        };
        match starting {
            Some(line) => c.starting = Some(line),
            None => c.approval = true,
        }
    }

    /// Client is redialing on its own (codec fallback). Raise the connecting
    /// modal: nothing sends `Launch` for this retry, so without it the shell
    /// is not streaming, not connecting, and a live pump is behind the
    /// console — A would launch a second session. Back → `CancelConnect`.
    ///
    /// `appear = 1.0`: the retry follows a live stream; fading in is a flash.
    pub(crate) fn session_reconnecting(&mut self, msg: &str) {
        self.in_stream = false;
        self.connect.end_dial();
        self.connect.show_card(Connecting {
            // The last connect card's title: `None` before the first, and an older connect's
            // after a launch that took the hold, which raises no card. `--connect` has no console.
            title: self.last_connect_title.clone(),
            appear: 1.0,
            approval: false,
            starting: None,
            unlisted: None,
        });
        self.show_toast(msg.to_string());
    }

    /// A connect no press raised, as a start entry's or a link's: its takeover is whole on
    /// the next frame, and the screen under it is never seen.
    pub(crate) fn start_connect_covered(&mut self, intent: ConnectIntent) {
        self.field_up = 1.0;
        self.start_connect(intent);
    }

    /// Every connect starts here. One that asks first waits for the box's profile list
    /// ([`Self::tick_asking`]), under any connect card already up. One that can't ask, to a
    /// host another side plays on, joins that side; the rest dial now. After another takeover
    /// the ask's card is up at once. An ask starts a connect whose dial is no retry, unless
    /// [`Self::ask_again`] says so.
    pub(crate) fn start_connect(&mut self, mut intent: ConnectIntent) {
        let Some(ask) = intent.ask.take().filter(|_| self.profiles.asks()) else {
            // A host whose profiles this console can't read offers no second seat.
            if let Some(side) = self.side_on(&intent).filter(|_| intent.seat.is_none()) {
                return self.join_side(side);
            }
            return self.dial_when_seated(intent);
        };
        self.retry = false;
        if self.field_up > 0.0 && self.connect.card().is_none() {
            self.set_connecting(Some(intent.title.clone()));
        }
        // An answer left from an earlier ask is not this one's.
        self.console.take_profiles(&intent.fp_hex);
        self.send_cmd(ConsoleCmd::FetchProfiles {
            addr: intent.addr.clone(),
            mgmt: ask.mgmt,
            fp_hex: intent.fp_hex.clone(),
        });
        let since = self.t();
        let card = match std::mem::take(&mut self.connect) {
            Connect::Connecting(c) | Connect::Asking { card: Some(c), .. } => Some(c),
            _ => None,
        };
        let ask = Box::new(Asking {
            intent,
            ask,
            since,
            relist: None,
        });
        self.connect = Connect::Asking { ask, card };
    }

    /// The asking connect, once its list lands or [`PROFILES_WAIT`] passes. A refused pick being
    /// retried is read against the list first ([`profiles::relist`]). A host another side plays
    /// on is joined unless the list offers a second seat ([`profiles::second_seat`]), and then
    /// the picker opens with no pick applied. Otherwise who plays is core's [`profiles::ask`]
    /// over the card's remembered pick: a late or failed list dials as that pick, and the picker
    /// opens where the list leaves the choice open.
    pub(super) fn tick_asking(&mut self) {
        let t = self.t();
        let Connect::Asking { ask: a, card } = &self.connect else {
            return;
        };
        let answer = self.console.take_profiles(&a.intent.fp_hex);
        let waited = t - a.since;
        if answer.is_none() && waited < PROFILES_WAIT {
            if waited >= ASKING_CARD_AFTER && card.is_none() {
                let title = a.intent.title.clone();
                self.set_connecting(Some(title));
            }
            return;
        }
        let Connect::Asking { ask: a, .. } = std::mem::take(&mut self.connect) else {
            return;
        };
        let Asking {
            mut intent,
            ask,
            relist,
            ..
        } = *a;
        if let Some(answer) = &answer {
            self.profiles.learn(&intent.fp_hex, answer);
        }
        let fetched = match answer {
            Some(ProfilesAnswer::Listed(l)) => Some(Some(l)),
            Some(ProfilesAnswer::NoProfiles) => Some(None),
            Some(ProfilesAnswer::Failed(_)) | None => None,
        };
        // Core's reading of a refused pick: dial it once more while listed, forget it once gone.
        if let Some(line) = relist {
            let id = intent.profile.take().unwrap_or_default();
            match profiles::relist(&id, || fetched.clone()) {
                Relisted::Listed(row) => {
                    intent.profile = Some(row.id.clone());
                    intent.seat = Some(Seated {
                        row: *row,
                        mgmt: ask.mgmt,
                    });
                    return self.dial_when_seated(intent);
                }
                Relisted::Gone => self.send_cmd(ConsoleCmd::SetProfile {
                    key: ask.key.clone(),
                    profile: None,
                }),
                Relisted::Unknown => {
                    self.retry = false;
                    return self.show_toast_kind(line, ToastKind::Error);
                }
            }
        }
        // Another side plays on this host: join it, or ask who plays with no pick applied.
        if let Some(side) = self.side_on(&intent) {
            let split = self.split.as_ref();
            let in_use: Vec<Option<&str>> = (split.into_iter())
                .flat_map(|s| s.others_on(&intent.fp_hex).map(|(_, p)| p))
                .collect();
            let listed = fetched.flatten();
            if !profiles::second_seat(listed.as_deref(), &in_use) {
                return self.join_side(side);
            }
            let listed = listed.unwrap_or_default();
            let lead = (listed.iter())
                .find(|p| !in_use.contains(&Some(p.id.as_str())))
                .map(|p| p.id.clone());
            let ask = ProfileAsk { saved: None, ..ask };
            let screen =
                crate::screens::profiles::ProfilesScreen::before(intent, ask, listed, None, lead);
            return self.apply_nav(Nav::Push(Box::new(Screen::Profiles(screen))));
        }
        // The row as it stands now: a shelf's copy predates a pick made since it opened.
        let saved = self
            .hosts
            .iter()
            .find(|h| h.host_key() == ask.key)
            .map_or_else(|| ask.saved.clone(), |h| h.profile.clone());
        // Only a remembered pick plays unasked here. An ask exists only for a paired card.
        let record = KnownHost {
            paired: true,
            profile: saved.clone().filter(|p| p.remember),
            ..KnownHost::default()
        };
        match profiles::ask(Some(&record), None, || fetched) {
            // The picker writes the saved pick once the player picks.
            (Ask::Pick { listed, gone }, _) => {
                // An unremembered pick, else this run's last, leads the circles.
                let lead = (saved.as_ref().map(|p| p.id.as_str()))
                    .or_else(|| self.profiles.last_pick(&intent.fp_hex))
                    .map(str::to_string);
                let screen = crate::screens::profiles::ProfilesScreen::before(
                    intent,
                    ProfileAsk { saved, ..ask },
                    listed,
                    gone,
                    lead,
                );
                self.apply_nav(Nav::Push(Box::new(Screen::Profiles(screen))));
            }
            (Ask::Dial { send, row }, after) => {
                // The old seat's profile is the host's word for this device: it stays remembered.
                let keep = after.map(|p| ProfilePick {
                    remember: true,
                    ..p
                });
                if keep != record.profile {
                    self.send_cmd(ConsoleCmd::SetProfile {
                        key: ask.key,
                        profile: keep,
                    });
                }
                intent.profile = send;
                intent.seat = row.map(|row| Seated {
                    row,
                    mgmt: ask.mgmt,
                });
                self.dial_when_seated(intent);
            }
        }
    }

    /// Ask `host` for its profiles on the shell's own account, so its card and its shelf can
    /// offer who plays. One ask per host at a time; an ask already waited on covers it.
    pub(super) fn ask_profiles(&mut self, host: &HostRow) {
        let fp = &host.fp_hex;
        if !self.profiles.asks() || !host.answers() || fp.is_empty() || self.waits_on_profiles(fp) {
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

    /// Answers to asks nothing waits on go into the book.
    pub(super) fn collect_profiles(&mut self) {
        for fp in self.profiles.asked().to_vec() {
            if self.waits_on_profiles(&fp) {
                continue;
            }
            if let Some(answer) = self.console.take_profiles(&fp) {
                self.profiles.learn(&fp, &answer);
            }
        }
    }

    /// Takes the pictures that landed, and asks for those a paired host shows and nobody has.
    pub(super) fn collect_pictures(&mut self) {
        if !self.profiles.asks() {
            return;
        }
        for (url, bytes) in self.console.take_avatars() {
            crate::widgets::avatar::offer_picture(url, bytes);
        }
        crate::widgets::avatar::adopt_pictures();
        for h in self.hosts.iter().filter(|h| h.answers()) {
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
    fn waits_on_profiles(&self, fp: &str) -> bool {
        self.connect.asking().is_some_and(|a| a.intent.fp_hex == fp)
            || self
                .connect
                .seat_wait()
                .is_some_and(|w| w.intent.fp_hex == fp)
            || matches!(self.stack.last(), Some(Screen::Profiles(p)) if p.waiting() && p.fp_hex() == fp)
    }

    /// The picked profile's seat decides the dial (§9.2): dial now, wake a stopped seat, or
    /// wait for a starting one. An unavailable seat says why and does not dial. A locked
    /// profile's password comes before its dial.
    fn dial_when_seated(&mut self, mut intent: ConnectIntent) {
        let Some(Seated { row, mgmt }) = intent.seat.take() else {
            return self.dial(intent, None);
        };
        let detail = match seat_gate(&row) {
            SeatGate::Dial => return self.dial_or_prompt(intent, Some(&row)),
            SeatGate::Refuse(line) => return self.show_toast_kind(line, ToastKind::Error),
            SeatGate::Wake => {
                self.console.take_seat_wake();
                self.send_cmd(ConsoleCmd::WakeProfile {
                    addr: intent.addr.clone(),
                    mgmt,
                    fp_hex: intent.fp_hex.clone(),
                    id: row.id.clone(),
                });
                None
            }
            SeatGate::Wait { detail } => detail,
        };
        // An answer left from an earlier ask is not this wait's.
        self.console.take_profiles(&intent.fp_hex);
        self.connect = Connect::SeatWait(SeatWait {
            intent,
            mgmt,
            id: row.id,
            name: row.display_name,
            detail,
            polled: self.t(),
            appear: self.field_up,
        });
    }

    /// While a seat comes up: read the profile list every [`SEAT_POLL`] seconds. `ready` or
    /// `occupied` dials. `unavailable`, a wake that did not start the seat, or a list without
    /// the profile says why and stops, as core's seat watch does; the card's pick stays. A failed
    /// read waits for the next.
    pub(super) fn tick_seat_wait(&mut self) {
        if self.connect.seat_wait().is_none() {
            return;
        }
        let Connect::SeatWait(mut w) = std::mem::take(&mut self.connect) else {
            return;
        };
        let wake = (self.console.take_seat_wake())
            .filter(|(fp, id, _)| *fp == w.intent.fp_hex && *id == w.id);
        if let Some((.., wake)) = wake {
            let line = match wake {
                SeatWake::Refused => pf_l10n::host::apierr_device_not_allowed_to_wake_seat().into(),
                SeatWake::Failed(why) => pf_l10n::client::profile_wake_failed(&w.name, why),
            };
            return self.show_toast_kind(line, ToastKind::Error);
        }
        let answer = self.console.take_profiles(&w.intent.fp_hex);
        if let Some(answer) = &answer {
            self.profiles.learn(&w.intent.fp_hex, answer);
        }
        let listed = match answer {
            Some(ProfilesAnswer::Listed(listed)) => Some(listed),
            Some(ProfilesAnswer::NoProfiles) => Some(Vec::new()),
            Some(ProfilesAnswer::Failed(_)) | None => None,
        };
        if let Some(listed) = listed {
            let Some(row) = listed.iter().find(|p| p.id == w.id) else {
                let line = pf_l10n::client::profile_gone(&w.name);
                return self.show_toast_kind(line, ToastKind::Error);
            };
            match seat_gate(row) {
                SeatGate::Dial => return self.dial_or_prompt(w.intent, Some(row)),
                SeatGate::Refuse(line) => return self.show_toast_kind(line, ToastKind::Error),
                SeatGate::Wait { detail } => w.detail = detail,
                SeatGate::Wake => {}
            }
        }
        let now = self.t();
        if now - w.polled >= SEAT_POLL {
            w.polled = now;
            self.send_cmd(ConsoleCmd::FetchProfiles {
                addr: w.intent.addr.clone(),
                mgmt: w.mgmt,
                fp_hex: w.intent.fp_hex.clone(),
            });
        }
        self.connect = Connect::SeatWait(w);
    }

    /// Dial `intent`, whose profile is `row` as the box listed it: first the password or PIN
    /// prompt, where the profile needs one and this host carries it. The console holds no
    /// device key.
    fn dial_or_prompt(&mut self, intent: ConnectIntent, row: Option<&ListedProfile>) {
        match row {
            Some(row) if self.prompts_unlock => match unlock::before_dial(row.unlock, false) {
                Gate::Prompt { error } => self.prompt_unlock(intent, error),
                Gate::Dial | Gate::Key => self.dial(intent, None),
            },
            _ => self.dial(intent, None),
        }
    }

    /// The prompt for `intent`'s profile, `error` under its field: its PIN where its box lists
    /// it locked, else its password.
    pub(super) fn prompt_unlock(&mut self, intent: ConnectIntent, error: Option<String>) {
        if error.is_some() {
            self.cue(MenuPulse::Fail);
        }
        let id = intent.profile.clone().unwrap_or_default();
        let row = self.listed_row(&intent);
        let pin = row.is_some_and(|p| p.unlock.pin());
        let name = row
            .map(|p| p.display_name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(id);
        let host = self.host_name(&intent);
        let screen = crate::screens::unlock::UnlockScreen::new(intent, (name, host), pin, error);
        self.apply_nav(Nav::Push(Box::new(Screen::Unlock(screen))));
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
                self.set_connecting(Some(intent.title.clone()));
                let read = self.library.generation();
                if let Some(c) = self.connect.card_mut() {
                    c.unlisted = at.map(|(host, _)| (host, read));
                }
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
        let lib = (self.stack.iter().rev())
            .find(|s| !matches!(s, Screen::Profiles(_) | Screen::Unlock(_)))
            .and_then(Screen::shelf)?;
        let host = LaunchHost {
            id: id.clone(),
            addr: intent.addr.clone(),
            mgmt: lib.host_mgmt_port(),
            fp_hex: intent.fp_hex.clone(),
        };
        Some((host, lib.tile_rect(id)))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn asking(card: Option<Connecting>) -> Connect {
        let host = HostRow::default();
        let ask = Box::new(Asking {
            intent: ConnectIntent::to_host(&host, None),
            ask: ProfileAsk {
                key: String::new(),
                name: String::new(),
                mgmt: 0,
                saved: None,
            },
            since: 0.0,
            relist: None,
        });
        Connect::Asking { ask, card }
    }

    /// Each phase raises its own takeover. The card rides an ask and goes without it; the
    /// end of a dial leaves an ask waiting.
    #[test]
    fn a_connect_phase_owns_its_takeover_and_its_card() {
        let card = |title: &str| Connecting {
            title: Some(title.into()),
            appear: 0.0,
            approval: false,
            starting: None,
            unlisted: None,
        };
        let mut c = asking(None);
        assert_eq!(c.takeover(), Some(Takeover::Asking));
        c.show_card(card("Den"));
        assert_eq!(c.card().and_then(|c| c.title.as_deref()), Some("Den"));
        assert_eq!(
            c.takeover(),
            Some(Takeover::Asking),
            "the card waits on the ask"
        );
        c.end_dial();
        assert!(c.card().is_none() && c.asking().is_some());

        let mut c = Connect::Idle;
        c.show_card(card("Den"));
        assert_eq!(c.takeover(), Some(Takeover::Connecting));
        c.drop_card();
        assert!(matches!(c, Connect::Idle));
        assert_eq!(c.takeover(), None);
    }
}

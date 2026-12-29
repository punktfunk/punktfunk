//! The connect pipeline: a press on a host or a game, the profile and seat checks before
//! the dial, the connecting card, and the launch hold until the game is up.

use super::{Shell, ToastKind};
pub(super) use crate::core::connect::{Connect, Connecting, Event};
use crate::core::hold::{self, LaunchHost, Launching, Tile};
use crate::core::{connect, seat, Events};
use crate::library::LibraryGame;
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::{ConnectIntent, Nav, ProfileAsk, Screen};
use pf_client_core::connect::{ConnectAttempt, ConnectOutcome, ExitRoute, HostTarget};
use pf_client_core::console::OverlayAction;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::profiles::{ListedProfile, UnlockNeed};
use pf_client_core::unlock::{self, Gate, Pending};
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use skia_safe::Rect;

/// The last dial the shell raised, which its end is read against.
pub(super) struct Dialed {
    /// The dial again: its profile named, its checks behind it.
    intent: ConnectIntent,
    /// What core's `exit_route` reads: the profile named, the retry, the unlock carried.
    attempt: ConnectAttempt,
    /// The dial streamed: an unknown profile after that is a toast.
    streamed: bool,
}

/// Where a title's tile stands, for the hold to have its cover leave from.
fn tile(r: Rect) -> Tile {
    Tile {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

impl From<Tile> for Rect {
    fn from(t: Tile) -> Rect {
        Rect::new(t.left, t.top, t.right, t.bottom)
    }
}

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
        let line = match &outcome {
            // It says what to do on its own.
            ConnectOutcome::JoinFailed { msg, .. } => msg.clone(),
            _ => pf_l10n::client::dial_connect_failed(said.unwrap_or_default()),
        };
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
        self.cue(MenuPulse::Fail);
        true
    }

    /// Everyone on this side moves to `side`, then this side closes and its room goes back.
    pub(super) fn join_and_close(&mut self, side: pf_client_core::sides::SideId) {
        self.connect_step(connect::Event::Join(side));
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
    /// stream until its game is up, and gives up on it no sooner than its limits after this.
    pub(crate) fn first_picture(&mut self) {
        self.start = None;
        if self.pictures && self.connect.card().is_some() {
            self.connect_step(connect::Event::CardOver);
            self.enter_stream();
        }
        self.hold_step(hold::Event::Picture);
    }

    /// The host answered. The connect card goes, or with [`Shell::pictures`] stays until the
    /// first picture; a launch hold stays over the stream until its game is up.
    pub(crate) fn session_streaming(&mut self) {
        if let Some(d) = &mut self.dialed {
            d.attempt.on_ready();
            // A redial of this stream takes nothing over.
            d.intent.take_over = false;
            d.streamed = true;
        }
        if self.pictures && self.connect.card().is_some() {
            return;
        }
        self.connect_step(connect::Event::CardOver);
        match self.connect.launching() {
            None => self.enter_stream(),
            Some(_) => self.in_stream = false,
        }
        self.hold_step(hold::Event::Streaming);
    }

    pub(super) fn hold_step(&mut self, event: hold::Event) {
        let effects = hold::step(&mut self.connect, event);
        self.carry_out(effects);
    }

    /// The hold for a launched title, or `None` for one the shelf no longer lists.
    ///
    /// Every platform, not just the desktop. The console is the launch screen wherever it is
    /// the launcher — a host that has a stream view of its own waits for
    /// [`OverlayAction::ShowStream`] before switching to it, rather than drawing a second
    /// launch screen of its own on top of this one.
    fn launch_hold(&self, host: LaunchHost, from: Tile) -> Option<Launching> {
        let game = Events::title(&self.library, &host.id)?;
        Some(Launching::new(host, &game, from, self.field_up))
    }

    /// The hold takes the place of the card of a title that its shelf lists only now, while the
    /// dial is still out.
    pub(super) fn hold_listed(&mut self, game: &LibraryGame) {
        let Connect::Connecting(Connecting {
            unlisted: Some(host),
            ..
        }) = &self.connect
        else {
            return;
        };
        let hold = Launching::new(host.clone(), game, Tile::default(), self.field_up);
        self.hold_step(hold::Event::Raise(Some(Box::new(hold))));
    }

    /// The hold is down, and the stream comes through. A host that swaps to a stream view of its
    /// own has held the session since the dial landed, and this releases it; one that composites
    /// this console over its stream ignores it.
    pub(super) fn show_stream(&mut self) {
        self.enter_stream();
        self.actions.push_back(OverlayAction::ShowStream);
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
        // The session's own note may not have reached this copy of the settings yet.
        if std::mem::take(&mut self.scan_stalled) {
            self.settings.note_wifi_scan_stall();
        }
        self.offer_wifi_lock();
    }

    /// Offers to keep the Wi-Fi on one access point, where the device can and
    /// [`pf_client_core::trust::Settings::wifi_lock_asks`] says so.
    pub(crate) fn offer_wifi_lock(&mut self) {
        if self.device.wifi_lock && self.settings.wifi_lock_asks() {
            let ask = crate::view::Hosted::of(crate::screens::prompt::Question::wifi_lock());
            self.push_screen(Screen::Prompt(ask));
        }
    }

    /// The dial joins its host through an invite.
    pub(super) fn joins(&self) -> bool {
        self.dialed.as_ref().is_some_and(|d| d.intent.joins)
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

    /// Asks the host in use who plays there, until it said so: the bar shows them.
    pub(super) fn ask_who_plays(&mut self) {
        let asks = |h: &&HostRow| h.online && self.profiles.listed(&h.fp_hex).is_none();
        if let Some(host) = self.host_in_use().filter(asks).cloned() {
            self.ask_profiles(&host);
        }
    }

    /// Asks for the pictures that a paired host shows and nobody has asked for.
    pub(super) fn ask_pictures(&mut self) {
        if !self.profiles.asks() {
            return;
        }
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
        self.device.code = None;
        if self.prompts_unlock {
            self.console.put_unlock(unlock);
        }
        let at = self.launch_from(&intent);
        match (at.clone()).and_then(|(host, from)| self.launch_hold(host, from)) {
            Some(hold) => self.hold_step(hold::Event::Raise(Some(Box::new(hold)))),
            None => {
                let mut card = Connecting::new(Some(intent.title.clone()), self.field_up);
                card.unlisted = at.map(|(host, _)| host);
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
            take_over: intent.take_over,
        });
    }

    /// Where a title launched off a shelf is asked after, and the tile its cover leaves: the
    /// shelf knows the host's management port and where it drew the tile. A picker or a
    /// prompt on top is leaving: its shelf is under it.
    fn launch_from(&self, intent: &ConnectIntent) -> Option<(LaunchHost, Tile)> {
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
        Some((host, tile(screen.tile_rect(id))))
    }

    /// Ask this device's own host to start `intent`'s title, under the hold. Nothing dials. A
    /// title off no shelf holds from where it stands; one with no title has nothing to start. A
    /// launcher gets no hold: the host lists it no further than its start, so nothing would say
    /// when it is gone and the console may take the screen back.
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
            (host, Tile::default())
        });
        // An answer left from an earlier launch is not this one's.
        self.events.drop_local_launch(&self.console);
        self.bus.send(ConsoleCmd::LaunchLocal {
            mgmt: host.mgmt,
            port: intent.port,
            fp_hex: intent.fp_hex,
            app_id,
        });
        let hold = self.launch_hold(host, from).filter(|hold| !hold.launcher);
        let hold = hold.map(|mut hold| {
            hold.local = true;
            Box::new(hold)
        });
        self.hold_step(hold::Event::Raise(hold));
    }
}

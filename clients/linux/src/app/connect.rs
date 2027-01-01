//! The connect flow: the trust gate, the session child's life, deep links and the console.

use super::*;
use pf_client_core::connect::CardKey;
use pf_client_core::orchestrate::{LinkStep, Opens};
use pf_l10n::{client, common, desktop};
use punktfunk_core::quic::StartStatus;
use std::collections::BTreeMap;
use std::time::Duration;

/// What holds a host's slot. Whatever asks for it while it is taken is ignored.
#[derive(Default)]
pub(super) enum Slot {
    #[default]
    Free,
    /// A profile read: it ends on its own.
    Held,
    /// The dialog waiting for a profile's seat to come up.
    Seat(Box<profile::SeatWait>),
    /// The session child, from spawn to exit, and the host's name from its first frame.
    Session(CancelHandle, Option<String>),
}

/// One host's connect, what holds its slot, and the dialog a request for access leaves up.
#[derive(Default)]
pub(super) struct Flight {
    /// The connect the card's last click started. Its detours read the request from it, and
    /// its session's ready and exit are read against it.
    pub(super) connect: Option<Connect>,
    pub(super) slot: Slot,
    /// The "waiting for approval" dialog with its Cancel handler. A shared slot, not a
    /// message: a dialog is a main-thread object and `AppMsg` is `Send`.
    pub(super) waiting: crate::app::gate::WaitingSlot,
    /// The last thing a session's host waited on before the first picture.
    pub(super) start: Option<StartStatus>,
    /// Whether the host's sound is off here, as a pad session last reported. `None` toward a
    /// host that can't send it.
    pub(super) muted: Option<bool>,
}

impl Flight {
    fn busy(&self) -> bool {
        !matches!(self.slot, Slot::Free)
    }

    /// Its connect asks for a pad session, not a stream.
    fn controller(&self) -> bool {
        (self.connect.as_ref()).is_some_and(|c| c.request().controller)
    }

    /// Dismisses the waiting dialog without its Cancel handler running. `close()` emits the
    /// close response, so the handler goes first, or closing it here reads as the user's
    /// Cancel.
    pub(super) fn close_waiting(&self) {
        if let Some((w, handler)) = self.waiting.borrow_mut().take() {
            w.disconnect(handler);
            w.close();
        }
    }
}

/// A session's key: its card's, and the profile it plays as (`None`: it named none). One host
/// streams once per profile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SessionKey {
    pub card: CardKey,
    pub profile: Option<String>,
}

/// Every card's connect by [`ConnectRequest::card_key`], one at a time, and every session by
/// [`SessionKey`]: hosts stream side by side, and one host once per profile.
#[derive(Default)]
pub(super) struct Flights {
    pub(super) hosts: BTreeMap<CardKey, Flight>,
    /// The running sessions, each with the connect that dialed it.
    pub(super) sessions: BTreeMap<SessionKey, Flight>,
    /// The console or a speed test runs. The console owns the screen and the pads, a speed
    /// test owns the link, so neither shares the shell with a connect.
    alone: bool,
}

impl Flights {
    pub(super) fn of(&mut self, key: &CardKey) -> &mut Flight {
        self.hosts.entry(key.clone()).or_default()
    }

    /// `key`'s card can't take a connect now: one is on its way.
    pub(super) fn busy(&self, key: &CardKey) -> bool {
        self.alone || self.hosts.get(key).is_some_and(Flight::busy)
    }

    /// Every flight (for cards and for sessions) keyed by card.
    fn all(&self) -> impl Iterator<Item = (&CardKey, &Flight)> {
        let sessions = self.sessions.iter().map(|(at, f)| (&at.card, f));
        self.hosts.iter().chain(sessions)
    }

    /// The profiles card `card` streams as now.
    pub(super) fn streaming_as(&self, card: &CardKey) -> Vec<Option<String>> {
        let of_card = self.sessions.keys().filter(|at| at.card == *card);
        of_card.map(|at| at.profile.clone()).collect()
    }

    /// `req`'s invite is being joined with, and its host has not let this device in yet.
    pub(super) fn joining(&self, req: &ConnectRequest) -> bool {
        let same = |c: &Connect| match (&c.request().host.invite, &req.host.invite) {
            (Some(held), Some(link)) => held.same_invite(link),
            _ => false,
        };
        (self.all())
            .filter(|(_, f)| f.busy() || matches!(f.slot, Slot::Session(_, None)))
            .any(|(_, f)| f.connect.as_ref().is_some_and(same))
    }

    /// Card `card` connects or streams: what may only start on an idle host waits.
    pub(super) fn engaged(&self, card: &CardKey) -> bool {
        self.busy(card) || !self.streaming_as(card).is_empty()
    }

    /// A session of `card` has no first frame yet. Until it has one the card takes no other
    /// connect, so a second click never opens the picker over a stream that is starting.
    pub(super) fn starting(&self, card: &CardKey) -> bool {
        let dialing = |f: &Flight| matches!(f.slot, Slot::Session(_, None));
        (self.sessions.iter()).any(|(at, f)| at.card == *card && dialing(f))
    }

    /// A connect to `card` as `profile` can't start: the card connects already, or that
    /// profile streams there. One that names no profile needs the host idle.
    pub(super) fn taken(&self, card: &CardKey, profile: Option<&str>) -> bool {
        let Some(p) = profile else {
            return self.engaged(card);
        };
        let streams = self.streaming_as(card).contains(&Some(p.to_string()));
        self.busy(card) || self.starting(card) || streams
    }

    /// Files `key`'s connect under the card its host has once it is paired as `fp_hex`, and
    /// returns that card. A link without a fingerprint starts under its address, but the host
    /// just saved is keyed by its pin. `None`: no connect is left, or that card is busy.
    fn pinned(&mut self, key: &CardKey, fp_hex: &str) -> Option<CardKey> {
        let mut connect = self.hosts.get_mut(key)?.connect.take()?;
        connect.woken(connect.request().host.dialing(fp_hex));
        let card = connect.request().card_key();
        if self.busy(&card) {
            return None;
        }
        self.of(&card).connect = Some(connect);
        Some(card)
    }

    /// The pad session, dialing or playing. It has this device's controllers, so no other
    /// session runs beside it.
    fn pad(&self) -> Option<&Flight> {
        self.sessions.values().find(|f| f.controller())
    }

    /// The name of the host the pad session dials or plays on.
    pub(super) fn controller(&self) -> Option<&str> {
        let connect = self.pad()?.connect.as_ref()?;
        Some(connect.request().host.name.as_str())
    }

    /// Whether the pad session plays its host's sound here, as it last reported. `None` while
    /// there is nothing to switch.
    fn sound(&self) -> Option<bool> {
        self.pad()?.muted.map(|muted| !muted)
    }

    /// Asks the pad session to play its host's sound here, or to stop.
    pub(super) fn set_sound(&self, on: bool) {
        if let Some(Slot::Session(child, _)) = self.pad().map(|f| &f.slot) {
            child.mute(!on);
        }
    }

    /// What card `card` shows: streaming while one of its sessions does (or that this device
    /// is its controller), else what its host waits on, else connecting while anything of it
    /// is on its way.
    pub(super) fn phase(&self, card: &CardKey) -> Option<Phase> {
        let mut phase = None;
        for (_, flight) in self.all().filter(|(at, _)| *at == card) {
            match flight.slot {
                Slot::Free => {}
                Slot::Session(_, Some(_)) if flight.controller() => return Some(Phase::Controller),
                Slot::Session(_, Some(_)) => return Some(Phase::Streaming),
                _ => match flight.start {
                    Some(status) => phase = Some(Phase::Starting(status)),
                    None => phase = phase.or(Some(Phase::Connecting)),
                },
            }
        }
        phase
    }

    /// Anything at all is running.
    pub(super) fn any(&self) -> bool {
        self.alone || self.all().any(|(_, f)| f.busy())
    }

    /// Takes `key`'s slot for something that ends on its own. `false`: it is taken.
    pub(super) fn hold(&mut self, key: &CardKey) -> bool {
        let free = !self.busy(key);
        if free {
            self.of(key).slot = Slot::Held;
        }
        free
    }

    /// Frees a slot [`Flights::hold`] took.
    pub(super) fn release(&mut self, key: &CardKey) {
        let flight = self.of(key);
        if matches!(flight.slot, Slot::Held) {
            flight.slot = Slot::Free;
        }
    }

    /// Takes the whole shell for the console or a speed test. `false`: something is running.
    pub(super) fn hold_alone(&mut self) -> bool {
        let free = !self.any();
        self.alone |= free;
        free
    }

    pub(super) fn release_alone(&mut self) {
        self.alone = false;
    }

    /// Ends every session of card `key`, or every session with `None`. `terminate` records our
    /// own end on the child's handle, so an escalated kill does not read as a crash.
    pub(super) fn terminate(&self, key: Option<&CardKey>, grace: Duration) {
        for (at, flight) in self.all() {
            if let (true, Slot::Session(child, _)) = (key.is_none_or(|k| k == at), &flight.slot) {
                child.terminate(grace);
            }
        }
    }

    /// The sessions past their first frame: each one's card and profile. An earlier one may not
    /// have reached its seat, so no call names it.
    fn playing(&self) -> Vec<(CardKey, Option<String>)> {
        (self.sessions.iter())
            .filter(|(_, f)| matches!(f.slot, Slot::Session(_, Some(_))))
            .map(|(at, _)| (at.card.clone(), at.profile.clone()))
            .collect()
    }

    /// The names of the hosts streaming (each host once, even when several of its profiles
    /// stream), and whether any stream is on its way out.
    fn streams(&self) -> (Vec<&str>, bool) {
        let (mut seen, mut names, mut closing) = (Vec::new(), Vec::new(), false);
        for (card, flight) in self.all() {
            match &flight.slot {
                Slot::Session(child, Some(_)) if child.is_cancelled() => closing = true,
                Slot::Session(_, Some(name)) if !seen.contains(&card) => {
                    seen.push(card);
                    names.push(name.as_str());
                }
                _ => {}
            }
        }
        (names, closing)
    }

    /// The sessions the banner's button would end, the ones still dialing among them.
    fn live_sessions(&self) -> usize {
        let live = |(_, f): &(&CardKey, &Flight)| matches!(&f.slot, Slot::Session(c, _) if !c.is_cancelled());
        self.all().filter(live).count()
    }
}

/// Whether `route` dials again and therefore needs the exited session's `Connect` back on the
/// card slot.
fn route_redials(route: &ExitRoute) -> bool {
    matches!(
        route,
        ExitRoute::Repair(_)
            | ExitRoute::RedialProfile { .. }
            | ExitRoute::Unlock { .. }
            | ExitRoute::Wake
    )
}

/// Restores `connect` onto `card`'s slot when `route` dials again and no other connect or
/// dialog already holds `card`. Returns whether `connect` was restored.
fn restore_connect_on_exit(
    flights: &mut Flights,
    card: &CardKey,
    route: &ExitRoute,
    connect: Connect,
) -> bool {
    if !route_redials(route) || flights.busy(card) || flights.of(card).connect.is_some() {
        return false;
    }
    flights.of(card).connect = Some(connect);
    true
}

/// The banner's line for the hosts streaming.
fn streaming_line(names: &[&str]) -> String {
    match names {
        [one] => desktop::desktop_streaming_from_one(one),
        [first, second] => desktop::desktop_streaming_from_two(first, second),
        many => desktop::desktop_streaming_from_many(many.len() as u64),
    }
}

/// A link's connect, on a worker, since [`orchestrate::opens`] blocks for the loopback look.
/// This device's own host opens its shelf, which plays the link's title. Any other host dials,
/// waking first on `wake`.
fn link_connect(sender: relm4::Sender<AppMsg>, req: ConnectRequest, wake: bool) {
    let spawned = std::thread::Builder::new()
        .name("punktfunk-link".into())
        .spawn(move || {
            sender.emit(match orchestrate::opens(req) {
                Opens::Shelf(req) => AppMsg::OpenLibrary(req),
                Opens::Connect(req) if wake => AppMsg::WakeConnect(req),
                Opens::Connect(req) => AppMsg::Connect(req),
            })
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "link thread did not start");
    }
}

impl AppModel {
    /// A click on a card, `asleep` when the card reads its host as asleep: the connect starts,
    /// with the magic packet first where [`Connect::start`] says, then its gate. A click while
    /// the card connects or one of its sessions still starts is ignored. A pad session runs
    /// alone, so a click beside one says so, and so does a click for one beside a session.
    pub(super) fn connect(
        &mut self,
        req: ConnectRequest,
        asleep: bool,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(host) = self.flights.controller() {
            return self.toast(&client::controller_connected(host));
        }
        if req.controller && self.flights.any() {
            return self.toast(client::link_session_running());
        }
        let key = req.card_key();
        if !self.flights.busy(&key) && !self.flights.starting(&key) {
            self.begin(req, asleep);
            self.gate(&key, sender);
        }
    }

    /// A click in the Library, `asleep` as for [`Self::connect`]. A host that streams already
    /// says so: only its card and its page start a second profile there.
    pub(super) fn play(
        &mut self,
        req: ConnectRequest,
        asleep: bool,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        if self.flights.phase(&key) == Some(Phase::Streaming) {
            return self.toast(client::link_session_running());
        }
        self.connect(req, asleep, sender);
    }

    /// Starts the connect for a click and files it in its card's flight, in place of an
    /// earlier one and the wake that one armed.
    fn begin(&mut self, req: ConnectRequest, asleep: bool) {
        let auto_wake = self.store.settings().auto_wake;
        let flight = self.flights.of(&req.card_key());
        let connect = Connect::start(req, asleep, auto_wake);
        // Fire and forget: a routed host never advertises, so the dial goes at once, and only
        // its failure falls into the wake wait. The card menu's Wake stays ungated.
        if connect.wakes_first() {
            let host = &connect.request().host;
            crate::wol::wake(&host.mac, host.addr.parse().ok());
        }
        flight.connect = Some(connect);
    }

    /// Opens the surface `key`'s connect gate picks: a pin asks who plays, a changed
    /// fingerprint gets the PIN dialog, a new `pair=optional` host the TOFU offer, and anything
    /// else delegated approval, which offers a request where the gate says, or PIN.
    pub(super) fn gate(&mut self, key: &CardKey, sender: &ComponentSender<Self>) {
        let Some(connect) = &self.flights.of(key).connect else {
            return;
        };
        let (req, next) = (connect.request().clone(), connect.gate(&self.store.hosts()));
        match next {
            Gate::Dial { fp_hex } => self.ask_profile(req, fp_hex, false, sender),
            Gate::Pair { changed: true, .. } => {
                self.toast(pf_l10n::client::dial_fingerprint_changed());
                gate::pin_dialog(&self.window, sender, self.identity.clone(), req);
            }
            Gate::Tofu { .. } => gate::tofu_dialog(&self.window, sender, req),
            Gate::Pair { request, .. } => gate::approval_dialog(
                &self.window,
                sender,
                self.flights.of(key).waiting.clone(),
                self.identity.clone(),
                req,
                request,
            ),
            Gate::Home => {}
        }
    }

    /// A link's PIN pairing held as `fp_hex`: its connect moves to the paired host's card and
    /// asks who plays, as the gate's own dial does, where the link's `as=` wins over the saved
    /// pick.
    pub(super) fn paired(&mut self, key: CardKey, fp_hex: String, sender: &ComponentSender<Self>) {
        let Some(key) = self.flights.pinned(&key, &fp_hex) else {
            return;
        };
        let Some(connect) = &self.flights.of(&key).connect else {
            return;
        };
        if let Gate::Dial { fp_hex } = connect.paired(&fp_hex) {
            let req = connect.request().clone();
            self.ask_profile(req, fp_hex, false, sender);
        }
    }

    /// The wake wait found `key`'s host at `at`: its connect goes back into the gate there.
    pub(super) fn woken(&mut self, key: CardKey, at: HostTarget, sender: &ComponentSender<Self>) {
        let Some(mut connect) = self.flights.of(&key).connect.take() else {
            return;
        };
        connect.woken(at);
        let key = connect.request().card_key();
        if !self.flights.busy(&key) {
            self.flights.of(&key).connect = Some(connect);
            self.gate(&key, sender);
        }
    }

    /// Spawns the session for `key`'s connect once its trust is decided, unless the card is
    /// busy or its profile streams there already. The connect moves to the session, which
    /// frees the card for a connect as another profile. `name`: that profile's display name.
    pub(super) fn start_session(
        &mut self,
        key: CardKey,
        fp_hex: String,
        tofu: bool,
        dial: WhoPlays,
        name: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        if self.flights.busy(&key) {
            return;
        }
        let Some(mut connect) = self.flights.of(&key).connect.take() else {
            return;
        };
        let spec = connect.dial(&fp_hex, tofu, dial);
        let at = SessionKey {
            card: key.clone(),
            profile: spawn::plays_as(&spec),
        };
        if self.flights.taken(&key, at.profile.as_deref()) {
            return self.toast(client::link_session_running());
        }
        let host = &connect.request().host;
        let joining = host.invite.is_some().then(|| host.name.clone());
        self.hosts.emit(HostsMsg::ClearError);
        // No settings ride along: the spawner resolves this host's effective ones
        // (globals + its preset) for both the argv and the child's spec.
        match spawn::spawn_session(sender.input_sender().clone(), at.clone(), spec, name) {
            Ok(child) => {
                let flight = self.flights.sessions.entry(at).or_default();
                if let Some(name) = joining {
                    let child = child.clone();
                    gate::present_connecting(&self.window, &flight.waiting, &name, move || {
                        child.terminate(DISCONNECT_GRACE)
                    });
                }
                flight.slot = Slot::Session(child, None);
                flight.connect = Some(connect);
                self.show_card(&key);
                self.show_streams();
            }
            Err(e) => {
                self.show_card(&key);
                self.hosts.emit(HostsMsg::ShowError(e));
            }
        }
    }

    /// Card `card` shows what [`Flights::phase`] reads.
    pub(super) fn show_card(&self, card: &CardKey) {
        let phase = self.flights.phase(card);
        self.hosts.emit(HostsMsg::SetSession(card.clone(), phase));
    }

    /// The child is streaming. A pin trusted on first use is saved now, with the request's
    /// MACs.
    pub(super) fn session_ready(&mut self, key: SessionKey) {
        self.flights.of(&key.card).close_waiting();
        let Some(flight) = self.flights.sessions.get_mut(&key) else {
            return;
        };
        flight.close_waiting();
        let connect = flight.connect.as_mut();
        if let (Slot::Session(_, name), Some(c)) = (&mut flight.slot, &connect) {
            *name = Some(c.request().host.name.clone());
        }
        let trusted = connect.and_then(Connect::on_ready);
        self.show_card(&key.card);
        self.show_streams();
        // Ready proved the advertised fingerprint. The stream is up on a pin carried in
        // memory, so a failed save says so, or the host is gone at the next launch.
        if let Some(host) = trusted {
            let fp_hex = host.pin_or_empty();
            let saved = orchestrate::persist_on_ready(&host, fp_hex, false);
            self.store.reload(Changed::Hosts);
            match saved {
                Ok(()) => {
                    let shown = host.shown_fp();
                    let start = &shown[..16.min(shown.len())];
                    self.toast(&desktop::desktop_trust_trusted_toast(start))
                }
                Err(e) => self.toast(&desktop::desktop_trust_saved_failed(format!("{e:#}"))),
            }
        }
        self.hosts.emit(HostsMsg::Refresh);
    }

    /// The banner follows the sessions: who is streaming or which host this device is a
    /// controller for, or that the last ones are closing. The sound row stands under a
    /// controller's banner. The pages read from the store which profile each session plays as.
    pub(super) fn show_streams(&self) {
        self.store.set_streams(self.flights.playing());
        let (names, closing) = self.flights.streams();
        let live = self.flights.controller().filter(|_| !names.is_empty());
        let controller = live.map(client::controller_connected);
        self.hold_awake(controller.as_deref());
        self.sound
            .show(self.flights.sound().filter(|_| controller.is_some()));
        match names[..] {
            [] if closing => self.streaming.show(desktop::desktop_disconnecting(), None),
            [] => self.streaming.hide(),
            _ => self.streaming.show(
                &controller.unwrap_or_else(|| streaming_line(&names)),
                Some(match self.flights.live_sessions() {
                    1 => common::common_disconnect(),
                    _ => desktop::desktop_disconnect_all(),
                }),
            ),
        }
    }

    /// The child is gone: its session's flight goes, and the surface [`Connect::on_exit`] picks
    /// opens. A detour that dials again needs the connect back on the card
    /// ([`restore_connect_on_exit`]); where another connect holds the card, it says what failed.
    pub(super) fn session_exited(
        &mut self,
        key: SessionKey,
        code: i32,
        error: Option<pf_client_core::orchestrate::SessionError>,
        ended: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        self.flights.of(&key.card).close_waiting();
        let Some(flight) = self.flights.sessions.remove(&key) else {
            return;
        };
        flight.close_waiting();
        // Our own Disconnect is on the child's handle, whatever exit code the kill leaves.
        let cancelled = matches!(&flight.slot, Slot::Session(child, _) if child.is_cancelled());
        let outcome = ConnectOutcome::from_exit(code, error, ended, cancelled);
        let exit = flight.connect.map(|mut c| {
            let route = c.on_exit(&outcome, None);
            let req = c.request().clone();
            let restored = restore_connect_on_exit(&mut self.flights, &key.card, &route, c);
            (route, req, restored)
        });
        self.show_streams();
        self.show_card(&key.card);
        let Some((route, req, restored)) = exit else {
            return;
        };
        if matches!(route, ExitRoute::Silent | ExitRoute::Banner(_)) {
            self.offer_wifi_lock();
        }
        match route {
            ExitRoute::Silent => {}
            ExitRoute::Banner(msg) => {
                // Beside another stream the line has to say which host it is about.
                self.hosts.emit(HostsMsg::ShowError(if self.flights.any() {
                    client::dial_host_reason(&req.host.name, msg)
                } else {
                    msg
                }));
            }
            ExitRoute::NotJoined { msg, again } => {
                gate::not_joined_dialog(&self.window, sender, req, &msg, again);
            }
            ExitRoute::Repair(msg) if restored => {
                self.toast(&msg);
                // Once the pairing holds, the connect goes where `Connect::paired` says: a link's
                // dials, as after its first pairing, and a card's goes back to the hosts.
                gate::pin_dialog(&self.window, sender, self.identity.clone(), req);
            }
            ExitRoute::Repair(msg) => self.hosts.emit(HostsMsg::ShowError(msg)),
            ExitRoute::RedialProfile { id, msg } if restored => {
                match req.host.pin().map(str::to_string) {
                    Some(fp_hex) => self.reask_profile(req, fp_hex, id, msg, sender),
                    None => {
                        self.flights.of(&key.card).connect = None;
                        self.hosts.emit(HostsMsg::ShowError(msg));
                    }
                }
            }
            ExitRoute::RedialProfile { msg, .. } => self.hosts.emit(HostsMsg::ShowError(msg)),
            ExitRoute::ForgetProfileThen(msg) => {
                self.forget_profile(&req, key.profile.as_deref());
                self.hosts.emit(HostsMsg::ShowError(msg));
            }
            ExitRoute::Unlock { id, error, sent } if restored => {
                match req.host.pin().map(str::to_string) {
                    Some(fp_hex) => self.reask_unlock(req, fp_hex, id, error, sent, sender),
                    None => {
                        self.flights.of(&key.card).connect = None;
                        self.hosts
                            .emit(HostsMsg::ShowError(error.unwrap_or_else(|| {
                                trust::connect_reject_message(
                                    punktfunk_core::reject::RejectReason::ProfileLocked,
                                )
                            })));
                    }
                }
            }
            ExitRoute::Unlock { error, .. } => {
                self.hosts
                    .emit(HostsMsg::ShowError(error.unwrap_or_else(|| {
                        trust::connect_reject_message(
                            punktfunk_core::reject::RejectReason::ProfileLocked,
                        )
                    })))
            }
            ExitRoute::Wake if restored => gate::wake_and_connect(&self.window, sender, req),
            // Another connect holds the card, so the failed dial ends here.
            ExitRoute::Wake => self
                .hosts
                .emit(HostsMsg::ShowError(client::dial_host_reason(
                    &req.host.name,
                    client::dial_no_answer(),
                ))),
        }
    }

    /// Offers to keep the Wi-Fi on one access point after a stream that a scan stalled, once
    /// nothing streams. The session noted the stall in the settings file.
    fn offer_wifi_lock(&self) {
        if self.flights.any() {
            return;
        }
        self.store.reload(Changed::Settings);
        let asks = self.store.settings().wifi_lock_asks();
        if asks && pf_client_core::wifi_lock::offered() {
            gate::wifi_lock_dialog(&self.window, self.store.clone());
        }
    }

    /// Holds the desktop's idle and suspend off while this device is a controller, with `why`
    /// as the reason the desktop shows. A stream's window holds them itself; a pad session
    /// has no window, and a controller's input counts as activity on no desktop.
    fn hold_awake(&self, why: Option<&str>) {
        let app = relm4::main_application();
        match (why, self.awake.take()) {
            (Some(why), None) => {
                let flags =
                    gtk::ApplicationInhibitFlags::IDLE | gtk::ApplicationInhibitFlags::SUSPEND;
                let cookie = app.inhibit(Some(&self.window), flags, Some(why));
                self.awake.set((cookie != 0).then_some(cookie));
            }
            (None, Some(cookie)) => app.uninhibit(cookie),
            (_, held) => self.awake.set(held),
        }
    }

    /// `until_no_pads`: a controller connecting opened it, so it hands the desk back once the
    /// last one is gone (never mid-stream; the session decides that).
    pub(super) fn open_console(&mut self, sender: &ComponentSender<Self>, until_no_pads: bool) {
        if !self.flights.hold_alone() {
            return;
        }
        // The session also fullscreens itself on the Deck and under gamescope.
        let settings = self.store.settings();
        let fullscreen = settings.fullscreen_on_stream || settings.fullscreen_always();
        drop(settings);
        let out = sender.input_sender().clone();
        match spawn::spawn_console(out, fullscreen, until_no_pads) {
            Ok(console) => self.console = Some(console),
            Err(e) => {
                self.flights.release_alone();
                self.hosts.emit(HostsMsg::ShowError(e));
            }
        }
    }

    /// Routes a `punktfunk://` URL by [`orchestrate::link_step`], which holds every rule a link
    /// keeps. This end raises the messages a card click raises, so a link gets the card's wake,
    /// trust and error surfaces. A link never ends a running session, and only this end knows
    /// what runs. Another host streams beside it, and so does a profile the link names that has
    /// its own seat on the same host ([`profile::next_step`]).
    pub(super) fn open_deep_link(&mut self, url: &str, sender: &ComponentSender<AppModel>) {
        let link = match pf_client_core::deeplink::parse(url) {
            Ok(l) => l,
            Err(e) => return self.toast(&e.message()),
        };
        // The URL holds an invite's secret; the parsed link prints without it.
        tracing::debug!(?link, "deep link");
        let step = orchestrate::link_step(
            &link,
            &self.store.hosts(),
            &self.store.presets(),
            &self.store.settings(),
        );
        match step {
            Ok(LinkStep::Connect { req, .. })
                if self.flights.taken(&req.card_key(), req.profile.as_deref()) =>
            {
                self.toast(client::link_session_running())
            }
            // The link opened again, as a way back to the app: the wait on screen goes on.
            Ok(LinkStep::Join(req)) if self.flights.joining(&req) => {}
            Ok(LinkStep::Pair(req) | LinkStep::Join(req))
                if self.flights.engaged(&req.card_key()) =>
            {
                self.toast(client::link_session_running())
            }
            Ok(LinkStep::Connect {
                req,
                wake,
                confirm: None,
            }) => link_connect(sender.input_sender().clone(), req, wake),
            Ok(LinkStep::Connect {
                req,
                wake,
                confirm: Some(body),
            }) => {
                let dialog = adw::AlertDialog::new(Some(client::link_confirm_title()), Some(&body));
                dialog.add_responses(&[
                    ("cancel", common::common_cancel()),
                    ("connect", common::common_connect()),
                ]);
                dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("connect"));
                dialog.set_close_response("cancel");
                let sender = sender.input_sender().clone();
                dialog.connect_response(Some("connect"), move |_, _| {
                    link_connect(sender.clone(), req.clone(), wake);
                });
                dialog.present(Some(&self.window));
            }
            Ok(LinkStep::Pair(req)) => {
                self.toast(&client::link_unpaired_host(&req.host.name));
                let key = req.card_key();
                self.begin(req.clone(), false);
                let connect = &self.flights.of(&key).connect;
                // A link with a fingerprint gets the card's choice, a request or a PIN.
                if connect.as_ref().is_some_and(|c| {
                    matches!(
                        c.gate(&self.store.hosts()),
                        Gate::Pair { request: true, .. }
                    )
                }) {
                    self.gate(&key, sender);
                } else {
                    gate::pin_dialog(&self.window, sender, self.identity.clone(), req);
                }
            }
            Ok(LinkStep::Browse(host)) => sender.input(AppMsg::OpenLibrary(ConnectRequest {
                host,
                ..ConnectRequest::default()
            })),
            Ok(LinkStep::Join(req)) => gate::join_dialog(&self.window, sender, req),
            Ok(LinkStep::Unsupported(route)) => {
                self.toast(&client::link_route_unsupported(route.as_str()))
            }
            Err(e) => self.toast(&e.message()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> CardKey {
        CardKey::parse(s)
    }

    /// A slot has one owner: a second taker is refused until `release` frees it. A session
    /// runs under its own key and leaves the card's slot alone.
    #[test]
    fn the_slot_has_one_owner() {
        let (mut flights, a) = (Flights::default(), key("a"));
        assert!(flights.hold(&a));
        assert!(!flights.hold(&a));
        flights.release(&a);
        assert!(!flights.busy(&a));

        // A session runs under its own key, so the card takes a profile read beside it.
        fly(&mut flights, "a", Some("anna"), Some("A"));
        assert!(flights.hold(&a));
        flights.release(&a);
        assert!(!flights.busy(&a));
        assert!(flights.engaged(&a), "the session outlives the read");
    }

    /// A stream takes its own host only: a second host dials beside it.
    #[test]
    fn hosts_connect_side_by_side() {
        let (mut flights, a, b) = (Flights::default(), key("a"), key("b"));
        fly(&mut flights, "a", None, Some("A"));
        assert!(flights.engaged(&a));
        assert!(!flights.engaged(&b));
        assert!(flights.hold(&b));
        flights.release(&b);
        assert!(flights.any(), "the stream still runs");
    }

    /// Files a session of `card` as `profile`: streaming from `name`, or still dialing.
    fn fly(flights: &mut Flights, card: &str, profile: Option<&str>, name: Option<&str>) {
        let at = SessionKey {
            card: key(card),
            profile: profile.map(str::to_string),
        };
        let slot = Slot::Session(CancelHandle::default(), name.map(str::to_string));
        flights.sessions.entry(at).or_default().slot = slot;
    }

    /// One host streams once per profile: a second profile connects beside the first, the
    /// same one is refused, and a connect naming none waits for the host to be idle.
    #[test]
    fn a_host_streams_once_per_profile() {
        let (mut flights, a) = (Flights::default(), key("a"));
        fly(&mut flights, "a", Some("anna"), Some("A"));
        assert_eq!(flights.streaming_as(&a), [Some("anna".to_string())]);
        assert!(!flights.busy(&a), "the card takes a second connect");
        assert!(flights.taken(&a, Some("anna")));
        assert!(!flights.taken(&a, Some("ben")));
        assert!(flights.taken(&a, None));
        assert!(flights.engaged(&a));
        assert!(!flights.engaged(&key("b")));
        assert!(flights.streaming_as(&key("ab")).is_empty());

        // A card on its way holds off every connect to it until it is done.
        assert!(flights.hold(&a));
        assert!(flights.taken(&a, Some("carla")));
    }

    /// A session with no first frame holds off every other connect to its card, a second
    /// profile's too.
    #[test]
    fn a_starting_session_holds_its_card() {
        let (mut flights, a) = (Flights::default(), key("a"));
        fly(&mut flights, "a", Some("anna"), None);
        assert!(flights.starting(&a));
        assert!(!flights.starting(&key("b")));
        assert!(flights.taken(&a, Some("ben")));
        fly(&mut flights, "a", Some("anna"), Some("A"));
        assert!(!flights.starting(&a));
        assert!(!flights.taken(&a, Some("ben")));
    }

    /// A link without a fingerprint starts under its address. Once paired, its connect is on
    /// the card of the host saved by that pairing, unless that card is busy.
    #[test]
    fn a_paired_link_moves_to_its_hosts_card() {
        let fp = "ab".repeat(32);
        let host = HostTarget::typed("Desk".into(), "10.0.0.2".into(), 9777);
        let req = ConnectRequest {
            host: host.clone(),
            from_link: true,
            ..ConnectRequest::default()
        };
        let (typed, saved) = (req.card_key(), CardKey::of_target(&host.dialing(&fp)));
        assert_ne!(typed, saved);
        let mut flights = Flights::default();
        flights.of(&typed).connect = Some(Connect::start(req.clone(), false, false));
        assert_eq!(flights.pinned(&typed, &fp), Some(saved.clone()));
        assert!(flights.of(&typed).connect.is_none());
        let moved = flights.of(&saved).connect.as_ref().unwrap().request();
        assert_eq!(moved.card_key(), saved);
        assert!(moved.from_link);
        assert_eq!(flights.pinned(&typed, &fp), None, "nothing left to move");

        flights.of(&typed).connect = Some(Connect::start(req, false, false));
        assert!(flights.hold(&saved));
        assert_eq!(flights.pinned(&typed, &fp), None);
    }

    /// A card shows streaming while one of its sessions does, else what a session's host waits
    /// on, else connecting while anything of it is on its way.
    #[test]
    fn a_card_shows_its_sessions() {
        let (mut flights, a) = (Flights::default(), key("a"));
        assert_eq!(flights.phase(&a), None);
        flights.hold(&a);
        assert_eq!(flights.phase(&a), Some(Phase::Connecting));
        flights.release(&a);
        fly(&mut flights, "a", Some("ben"), None);
        assert_eq!(flights.phase(&a), Some(Phase::Connecting));
        let status = StartStatus::default();
        for ben in flights.sessions.values_mut() {
            ben.start = Some(status);
        }
        assert_eq!(flights.phase(&a), Some(Phase::Starting(status)));
        fly(&mut flights, "a", None, Some("A"));
        assert_eq!(flights.phase(&a), Some(Phase::Streaming));
        assert_eq!(flights.phase(&key("b")), None);
    }

    /// A pad session's card says controller, not streaming, and the session is named from its
    /// dial on, so nothing starts beside it.
    #[test]
    fn a_card_shows_its_pad_session() {
        let (mut flights, a) = (Flights::default(), key("a"));
        fly(&mut flights, "a", None, None);
        assert_eq!(flights.controller(), None);
        let host = HostTarget::typed("Desk".into(), "10.0.0.2".into(), 9777);
        let req = ConnectRequest {
            host,
            controller: true,
            ..ConnectRequest::default()
        };
        for pad in flights.sessions.values_mut() {
            pad.connect = Some(Connect::start(req.clone(), false, false));
        }
        assert_eq!(flights.controller(), Some("Desk"));
        assert_eq!(
            flights.sound(),
            None,
            "no switch before the session reports"
        );
        for pad in flights.sessions.values_mut() {
            pad.muted = Some(true);
        }
        assert_eq!(flights.sound(), Some(false));
        assert_eq!(flights.phase(&a), Some(Phase::Connecting));
        fly(&mut flights, "a", None, Some("Desk"));
        assert_eq!(flights.phase(&a), Some(Phase::Controller));
    }

    /// A card's Disconnect ends each of its sessions, the banner lists each host once, and
    /// `live_sessions` still counts every running stream.
    #[test]
    fn a_card_s_disconnect_ends_every_profile() {
        let mut flights = Flights::default();
        for (card, profile) in [("a", Some("anna")), ("a", Some("ben")), ("b", None)] {
            fly(&mut flights, card, profile, Some(&card.to_uppercase()));
        }
        assert!(!flights.hold_alone(), "a stream keeps the shell shared");
        assert_eq!(flights.streams(), (vec!["A", "B"], false));
        assert_eq!(flights.live_sessions(), 3);
        flights.terminate(Some(&key("a")), Duration::ZERO);
        assert_eq!(flights.streams(), (vec!["B"], true));
        assert_eq!(flights.live_sessions(), 1);
    }

    /// Exiting a stream only restores its `Connect` for routes that redial, and never
    /// clobbers a second connect already open on the same card.
    #[test]
    fn session_exit_preserves_open_card_connect() {
        let (mut flights, a) = (Flights::default(), key("a"));
        let make = |name: &str| {
            let mut req = ConnectRequest::default();
            req.host.name = name.into();
            Connect::start(req, false, false)
        };
        flights.of(&a).connect = Some(make("picker"));

        // Non-redialing exit leaves the open picker's Connect untouched.
        assert!(!restore_connect_on_exit(
            &mut flights,
            &a,
            &ExitRoute::Silent,
            make("exited")
        ));
        assert_eq!(
            flights.of(&a).connect.as_ref().unwrap().request().host.name,
            "picker"
        );

        // Even a redialing exit does not overwrite an open picker's Connect.
        let redial = ExitRoute::RedialProfile {
            id: "ben".into(),
            msg: "gone".into(),
        };
        assert!(!restore_connect_on_exit(
            &mut flights,
            &a,
            &redial,
            make("exited")
        ));
        assert_eq!(
            flights.of(&a).connect.as_ref().unwrap().request().host.name,
            "picker"
        );

        // Once the card slot is free, a redialing exit restores its Connect, while Silent
        // does not.
        flights.of(&a).connect = None;
        assert!(!restore_connect_on_exit(
            &mut flights,
            &a,
            &ExitRoute::Silent,
            make("silent")
        ));
        assert!(flights.of(&a).connect.is_none());
        assert!(restore_connect_on_exit(
            &mut flights,
            &a,
            &redial,
            make("redial")
        ));
        assert_eq!(
            flights.of(&a).connect.as_ref().unwrap().request().host.name,
            "redial"
        );
    }

    /// The console and a speed test run only when nothing else does, and hold off every host
    /// until they end.
    #[test]
    fn the_console_and_a_speed_test_run_alone() {
        let (mut flights, a) = (Flights::default(), key("a"));
        assert!(flights.hold_alone());
        assert!(!flights.hold_alone());
        assert!(flights.busy(&a));
        assert!(!flights.hold(&a));
        flights.release_alone();
        assert!(!flights.any());

        fly(&mut flights, "a", None, None);
        assert!(!flights.hold_alone(), "a stream keeps the shell shared");
    }

    /// The banner lists what streams, a dialing session stays off it, and a disconnect takes
    /// only the host it names.
    #[test]
    fn the_banner_follows_each_stream() {
        let mut flights = Flights::default();
        for (at, name) in [("a", Some("Alpha")), ("b", Some("Beta")), ("c", None)] {
            fly(&mut flights, at, None, name);
        }
        assert_eq!(flights.streams(), (vec!["Alpha", "Beta"], false));
        assert_eq!(flights.live_sessions(), 3, "the dial counts for the button");
        assert_eq!(flights.playing(), [(key("a"), None), (key("b"), None)]);

        flights.terminate(Some(&key("a")), Duration::ZERO);
        assert_eq!(flights.streams(), (vec!["Beta"], true));
        assert_eq!(flights.live_sessions(), 2);
        flights.terminate(None, Duration::ZERO);
        assert_eq!(flights.streams(), (vec![], true));
        assert_eq!(flights.live_sessions(), 0);
    }

    #[test]
    fn the_banner_counts_past_two() {
        assert_eq!(streaming_line(&["Desk"]), "Streaming from Desk");
        assert_eq!(
            streaming_line(&["Desk", "Den"]),
            "Streaming from Desk and Den"
        );
        assert_eq!(streaming_line(&["A", "B", "C"]), "Streaming from 3 hosts");
    }
}

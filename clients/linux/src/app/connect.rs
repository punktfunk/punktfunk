//! The connect flow: the trust gate, the session child's life, deep links and the console.

use super::*;
use pf_client_core::connect::CardKey;
use pf_l10n::{client, common, desktop};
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
}

impl Flight {
    fn busy(&self) -> bool {
        !matches!(self.slot, Slot::Free)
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

/// Every host's flight by [`ConnectRequest::card_key`]: hosts connect and stream side by side,
/// each with one session at most.
#[derive(Default)]
pub(super) struct Flights {
    pub(super) hosts: BTreeMap<CardKey, Flight>,
    /// The console or a speed test runs. The console owns the screen and the pads, a speed
    /// test owns the link, so neither shares the shell with a connect.
    alone: bool,
}

impl Flights {
    pub(super) fn of(&mut self, key: &CardKey) -> &mut Flight {
        self.hosts.entry(key.clone()).or_default()
    }

    /// `key`'s host can't take a connect now.
    pub(super) fn busy(&self, key: &CardKey) -> bool {
        self.alone || self.hosts.get(key).is_some_and(Flight::busy)
    }

    /// Anything at all is running.
    pub(super) fn any(&self) -> bool {
        self.alone || self.hosts.values().any(Flight::busy)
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

    /// Ends `key`'s session, or every session with `None`. `terminate` records our own end on
    /// the child's handle, so an escalated kill does not read as a crash.
    pub(super) fn terminate(&self, key: Option<&CardKey>, grace: Duration) {
        for (at, flight) in &self.hosts {
            if let (true, Slot::Session(child, _)) = (key.is_none_or(|k| k == at), &flight.slot) {
                child.terminate(grace);
            }
        }
    }

    /// The names of the hosts streaming, and whether any stream is on its way out.
    fn streams(&self) -> (Vec<&str>, bool) {
        let (mut names, mut closing) = (Vec::new(), false);
        for flight in self.hosts.values() {
            match &flight.slot {
                Slot::Session(child, Some(_)) if child.is_cancelled() => closing = true,
                Slot::Session(_, Some(name)) => names.push(name.as_str()),
                _ => {}
            }
        }
        (names, closing)
    }

    /// The sessions the banner's button would end, the ones still dialing among them.
    fn live_sessions(&self) -> usize {
        let live = |f: &&Flight| matches!(&f.slot, Slot::Session(c, _) if !c.is_cancelled());
        self.hosts.values().filter(live).count()
    }
}

/// The banner's line for the hosts streaming.
fn streaming_line(names: &[&str]) -> String {
    match names {
        [one] => desktop::desktop_streaming_from_one(one),
        [first, second] => desktop::desktop_streaming_from_two(first, second),
        many => desktop::desktop_streaming_from_many(many.len() as u64),
    }
}

/// A link's connect once its host is settled. Whether that host is this device is asked once,
/// off the UI thread, before [`link_msg`] picks the route.
fn link_connect(sender: relm4::Sender<AppMsg>, req: ConnectRequest, wake: bool) {
    let spawned = std::thread::Builder::new()
        .name("punktfunk-link".into())
        .spawn(move || {
            let here = req.host.pin().is_some_and(|fp| {
                pf_client_core::trust::local::look_once(req.host.port, fp);
                pf_client_core::trust::local::is_this_device(fp)
            });
            sender.emit(link_msg(req, wake, here));
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "link thread did not start");
    }
}

/// What a link raises. This device's own host is never dialed: its shelf opens, and plays the
/// link's title there. Any other host dials, waking first on `wake`.
fn link_msg(req: ConnectRequest, wake: bool, here: bool) -> AppMsg {
    match (here, wake) {
        (true, _) => AppMsg::OpenLibrary(ConnectRequest {
            preset: None,
            ..req
        }),
        (false, true) => AppMsg::WakeConnect(req),
        (false, false) => AppMsg::Connect(req),
    }
}

impl AppModel {
    /// A click on a card, `asleep` when the card reads its host as asleep: the connect starts,
    /// with the magic packet first where [`Connect::start`] says, then its gate.
    pub(super) fn connect(
        &mut self,
        req: ConnectRequest,
        asleep: bool,
        sender: &ComponentSender<Self>,
    ) {
        let key = req.card_key();
        if !self.flights.busy(&key) {
            self.begin(req, asleep);
            self.gate(&key, sender);
        }
    }

    /// Starts the connect for a click and files it in its card's flight. An earlier connect of
    /// that card hands on a wake it armed.
    fn begin(&mut self, req: ConnectRequest, asleep: bool) {
        let auto_wake = self.store.settings().auto_wake;
        let flight = self.flights.of(&req.card_key());
        let (connect, start) = match flight.connect.take() {
            Some(earlier) => earlier.start_over(req, asleep, auto_wake),
            None => Connect::start(req, asleep, auto_wake),
        };
        // Fire and forget: a routed host never advertises, so the dial goes at once, and only
        // its failure falls into the wake wait. The card menu's Wake stays ungated.
        if start == Start::PacketThenGate {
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

    /// A link's PIN pairing held as `fp_hex`: its connect dials, as the link's `as=`.
    pub(super) fn paired(&mut self, key: CardKey, fp_hex: String, sender: &ComponentSender<Self>) {
        let Some(connect) = &self.flights.of(&key).connect else {
            return;
        };
        if let Gate::Dial { fp_hex } = connect.paired(&fp_hex) {
            let dial = WhoPlays {
                profile: connect.request().profile.clone().map(Some),
                ..WhoPlays::default()
            };
            self.start_session(key, fp_hex, false, dial, sender);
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

    /// Spawns the session for `key`'s connect once its trust is decided, unless its slot is
    /// taken.
    pub(super) fn start_session(
        &mut self,
        key: CardKey,
        fp_hex: String,
        tofu: bool,
        dial: WhoPlays,
        sender: &ComponentSender<Self>,
    ) {
        if !self.flights.hold(&key) {
            return;
        }
        let Some(connect) = self.flights.of(&key).connect.as_mut() else {
            return self.flights.release(&key);
        };
        let spec = connect.dial(&fp_hex, tofu, dial);
        self.hosts.emit(HostsMsg::ClearError);
        self.hosts
            .emit(HostsMsg::SetSession(key.clone(), Some(Phase::Connecting)));
        // No settings ride along: the spawner resolves this host's effective ones
        // (globals + its preset) for both the argv and the child's spec.
        match spawn::spawn_session(sender.input_sender().clone(), spec) {
            Ok(child) => {
                self.flights.of(&key).slot = Slot::Session(child, None);
                self.show_streams();
            }
            Err(e) => {
                self.flights.release(&key);
                self.hosts.emit(HostsMsg::SetSession(key, None));
                self.hosts.emit(HostsMsg::ShowError(e));
            }
        }
    }

    /// The child is streaming. A pin trusted on first use is saved now, with the request's
    /// MACs.
    pub(super) fn session_ready(&mut self, key: CardKey) {
        let flight = self.flights.of(&key);
        flight.close_waiting();
        let connect = flight.connect.as_mut();
        if let (Slot::Session(_, name), Some(c)) = (&mut flight.slot, &connect) {
            *name = Some(c.request().host.name.clone());
        }
        let trusted = connect.and_then(Connect::on_ready);
        self.hosts
            .emit(HostsMsg::SetSession(key, Some(Phase::Streaming)));
        self.show_streams();
        // Ready proved the advertised fingerprint. The stream is up on a pin carried in
        // memory, so a failed save says so, or the host is gone at the next launch.
        if let Some(host) = trusted {
            let fp_hex = host.pin_or_empty();
            let saved = orchestrate::persist_on_ready(&host, fp_hex, false);
            self.store.reload(Changed::Hosts);
            match saved {
                Ok(()) => self.toast(&desktop::desktop_trust_trusted_toast(
                    &fp_hex[..16.min(fp_hex.len())],
                )),
                Err(e) => self.toast(&desktop::desktop_trust_saved_failed(format!("{e:#}"))),
            }
        }
        self.hosts.emit(HostsMsg::Refresh);
    }

    /// The banner follows the streams: who is streaming, or that the last ones are closing.
    pub(super) fn show_streams(&self) {
        let (names, closing) = self.flights.streams();
        match names[..] {
            [] if closing => self.streaming.show(desktop::desktop_disconnecting(), None),
            [] => self.streaming.hide(),
            _ => self.streaming.show(
                &streaming_line(&names),
                Some(match self.flights.live_sessions() {
                    1 => common::common_disconnect(),
                    _ => desktop::desktop_disconnect_all(),
                }),
            ),
        }
    }

    /// The child is gone: frees its host's slot and opens the surface [`Connect::on_exit`]
    /// picks, with the connect's request.
    pub(super) fn session_exited(
        &mut self,
        key: CardKey,
        code: i32,
        error: Option<pf_client_core::orchestrate::SessionError>,
        ended: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        let flight = self.flights.of(&key);
        flight.close_waiting();
        // Our own Disconnect is on the child's handle, whatever exit code the kill leaves.
        let held = std::mem::take(&mut flight.slot);
        let cancelled = matches!(held, Slot::Session(child, _) if child.is_cancelled());
        let outcome = ConnectOutcome::from_exit(code, error, ended, cancelled);
        let connect = flight.connect.as_mut();
        let exit = connect.map(|c| (c.on_exit(&outcome, None), c.request().clone()));
        self.show_streams();
        self.hosts.emit(HostsMsg::SetSession(key, None));
        let Some((route, req)) = exit else {
            return;
        };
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
            ExitRoute::Repair(msg) => {
                self.toast(&msg);
                // A repair pairing goes back to the hosts, a link's too.
                let req = ConnectRequest {
                    from_link: false,
                    ..req
                };
                gate::pin_dialog(&self.window, sender, self.identity.clone(), req);
            }
            ExitRoute::RedialProfile { id, msg } => match req.host.pin().map(str::to_string) {
                Some(fp_hex) => self.reask_profile(req, fp_hex, id, msg, sender),
                None => self.hosts.emit(HostsMsg::ShowError(msg)),
            },
            ExitRoute::ForgetProfileThen(msg) => {
                self.forget_profile(&req);
                self.hosts.emit(HostsMsg::ShowError(msg));
            }
            ExitRoute::Unlock { id, error, sent } => match req.host.pin().map(str::to_string) {
                Some(fp_hex) => self.reask_unlock(req, fp_hex, id, error, sent, sender),
                None => self
                    .hosts
                    .emit(HostsMsg::ShowError(error.unwrap_or_else(|| {
                        trust::connect_reject_message(
                            punktfunk_core::reject::RejectReason::ProfileLocked,
                        )
                    }))),
            },
            ExitRoute::Wake => gate::wake_and_connect(&self.window, sender, req),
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
        if let Err(e) = spawn::spawn_console(out, fullscreen, until_no_pads) {
            self.flights.release_alone();
            self.hosts.emit(HostsMsg::ShowError(e));
        }
    }

    /// Route a `punktfunk://` URL (design/client-deep-links.md §4.1). Parsing, host/preset
    /// resolution and every refusal rule — including "only a stable record id may dial
    /// unattended" — live in the shared brain (`plan_from_link`); this is only the GTK end of
    /// it: turn the outcome into the same messages a card click raises, so a link gets the
    /// identical wake, trust and error surfaces and NOT a second connect path of its own. A
    /// link to this device's own host takes its shelf's Play instead ([`link_msg`]).
    pub(super) fn open_deep_link(&mut self, url: &str, sender: &ComponentSender<AppModel>) {
        use pf_client_core::deeplink;
        use pf_client_core::orchestrate::{plan_from_link, PlanOutcome};

        tracing::debug!(%url, "deep link");
        let link = match deeplink::parse(url) {
            Ok(l) => l,
            Err(e) => return self.toast(&e.message()),
        };
        // A shelf dials nothing, so a guessable name needs no confirmation here.
        if link.route == deeplink::Route::Browse {
            let known = self.store.hosts();
            return match deeplink::resolve_host(&link, &known) {
                deeplink::HostResolution::Known(i) | deeplink::HostResolution::Confirm(i) => sender
                    .input(AppMsg::OpenLibrary(ConnectRequest {
                        host: HostTarget::from(&known.hosts[i]),
                        ..ConnectRequest::default()
                    })),
                _ => {
                    drop(known);
                    self.toast(client::link_host_not_saved())
                }
            };
        }
        let outcome = plan_from_link(
            &link,
            &self.store.hosts(),
            &self.store.presets(),
            &self.store.settings(),
        );
        match outcome {
            Ok(PlanOutcome::Connect(plan)) => {
                let req = ConnectRequest {
                    host: plan.host.clone(),
                    launch: plan.launch.clone(),
                    // `preset=` in a URL is a one-off, exactly like "Connect with ▸": it
                    // shapes this session and leaves the host's binding alone.
                    preset: plan.preset_override.clone(),
                    profile: link.as_profile.clone(),
                    ..ConnectRequest::default()
                };
                // Rule 2 of §3: never preempt a live session; another host streams beside it.
                // Only this layer knows what runs, which is why the brain leaves the check here.
                if self.flights.busy(&req.card_key()) {
                    return self.toast(client::link_session_running());
                }
                // A link is a launch like any other: with a MAC it takes the dial-first wake
                // path, so a sleeping host wakes instead of erroring.
                link_connect(sender.input_sender().clone(), req, plan.wake);
            }
            Ok(PlanOutcome::ConfirmConnect(plan)) => {
                // The link named this (saved, pinned) host by its LABEL or its ADDRESS rather
                // than by its record id. `x-scheme-handler/punktfunk` is registered by our
                // .desktop, so any web page can hand us such a URL and both of those are
                // guessable — the dial waits for a person. Deliberately not the PIN ceremony
                // below: this host is already pinned, and re-pairing it would throw that away.
                let req = ConnectRequest {
                    host: plan.host.clone(),
                    launch: plan.launch.clone(),
                    preset: plan.preset_override.clone(),
                    profile: link.as_profile.clone(),
                    ..ConnectRequest::default()
                };
                if self.flights.busy(&req.card_key()) {
                    return self.toast(client::link_session_running());
                }
                let mut body = client::link_confirm_asks(&req.host.name, &req.host.addr);
                if let Some(id) = &req.launch {
                    body.push_str("\n\n");
                    body.push_str(&client::link_confirm_launch(id));
                }
                if let Some(line) = plan
                    .overrides
                    .as_ref()
                    .and_then(pf_client_core::library::host_line)
                {
                    body.push_str("\n\n");
                    body.push_str(&line);
                }
                body.push_str("\n\n");
                body.push_str(client::link_confirm_guessable());
                let dialog = adw::AlertDialog::new(Some(client::link_confirm_title()), Some(&body));
                dialog.add_responses(&[
                    ("cancel", common::common_cancel()),
                    ("connect", common::common_connect()),
                ]);
                dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("connect"));
                dialog.set_close_response("cancel");
                let sender = sender.clone();
                let wake = plan.wake;
                dialog.connect_response(Some("connect"), move |_, _| {
                    // The same route the `Connect` arm takes, so the confirmed link gets the
                    // identical wake / trust / error surfaces a card click gets.
                    link_connect(sender.input_sender().clone(), req.clone(), wake);
                });
                dialog.present(Some(&self.window));
            }
            Ok(PlanOutcome::ConfirmUnknown(unknown)) => {
                // Known-but-unpinned, or not known at all: the link may not pair and may not
                // trust on its own, so it opens the ordinary ceremony under the user's eyes —
                // the PIN dialog, seeded with what the link claimed.
                let req = ConnectRequest {
                    host: HostTarget::claimed(&unknown),
                    launch: unknown.launch.clone(),
                    preset: unknown.preset.clone(),
                    profile: unknown.profile.clone(),
                    from_link: true,
                    ..ConnectRequest::default()
                };
                if self.flights.busy(&req.card_key()) {
                    return self.toast(client::link_session_running());
                }
                self.toast(&desktop::desktop_link_unpaired_host(&req.host.name));
                self.begin(req.clone(), false);
                gate::pin_dialog(&self.window, sender, self.identity.clone(), req);
            }
            Ok(PlanOutcome::Unsupported(route)) => {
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

    /// A slot has one owner: a second taker is refused, and `release` frees only what `hold`
    /// took.
    #[test]
    fn the_slot_has_one_owner() {
        let (mut flights, a) = (Flights::default(), key("a"));
        assert!(flights.hold(&a));
        assert!(!flights.hold(&a));
        flights.release(&a);
        assert!(!flights.busy(&a));

        flights.of(&a).slot = Slot::Session(CancelHandle::default(), None);
        assert!(!flights.hold(&a));
        flights.release(&a);
        assert!(flights.busy(&a), "a session's slot is not `hold`'s to free");
    }

    /// A stream takes its own host only: a second host dials beside it.
    #[test]
    fn hosts_connect_side_by_side() {
        let (mut flights, a, b) = (Flights::default(), key("a"), key("b"));
        flights.of(&a).slot = Slot::Session(CancelHandle::default(), Some("A".into()));
        assert!(flights.busy(&a));
        assert!(!flights.busy(&b));
        assert!(flights.hold(&b));
        flights.release(&b);
        assert!(flights.any(), "the stream still runs");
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

        flights.of(&a).slot = Slot::Session(CancelHandle::default(), None);
        assert!(!flights.hold_alone(), "a stream keeps the shell shared");
    }

    /// The banner lists what streams, a dialing session stays off it, and a disconnect takes
    /// only the host it names.
    #[test]
    fn the_banner_follows_each_stream() {
        let mut flights = Flights::default();
        for (at, name) in [("a", Some("Alpha")), ("b", Some("Beta")), ("c", None)] {
            let session = Slot::Session(CancelHandle::default(), name.map(str::to_string));
            flights.of(&key(at)).slot = session;
        }
        assert_eq!(flights.streams(), (vec!["Alpha", "Beta"], false));
        assert_eq!(flights.live_sessions(), 3, "the dial counts for the button");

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

    /// A link to this device's own host opens its shelf on the link's title, waking nothing
    /// and dialing nothing; a link to any other host dials.
    #[test]
    fn a_link_to_this_device_opens_its_shelf() {
        let req = ConnectRequest {
            launch: Some("steam:570".into()),
            preset: Some("aaaaaaaaaaaa".into()),
            ..ConnectRequest::default()
        };
        for wake in [false, true] {
            let AppMsg::OpenLibrary(open) = link_msg(req.clone(), wake, true) else {
                panic!("this device is never dialed");
            };
            assert_eq!(open.launch.as_deref(), Some("steam:570"));
            assert_eq!(open.preset, None, "its shelf pins no preset");
        }
        assert!(matches!(
            link_msg(req.clone(), true, false),
            AppMsg::WakeConnect(_)
        ));
        assert!(matches!(link_msg(req, false, false), AppMsg::Connect(r) if r.launch.is_some()));
    }
}

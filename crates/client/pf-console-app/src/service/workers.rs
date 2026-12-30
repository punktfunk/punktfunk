//! The work a command starts that blocks: the library and its covers, pairing, the sweep that
//! keeps the presence pips, waking a host, its power actions and screens, the log upload, the
//! speed test and the host's profiles. Each runs on a thread of its own and answers through the
//! shell's model or a channel the tick drains.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pf_client_core::connect::{self, WakeOutcome, Woken};
use pf_client_core::display_targets::{Pick, Targets};
use pf_client_core::host_actions;
use pf_client_core::host_list::same_host;
use pf_client_core::library::{agent_within, fetch_host_art};
use pf_client_core::profiles::{enumerate, start_seat};
use pf_client_core::trust::{self, Answered, HostEdit};
use pf_client_core::wol;
use pf_console_ui::{
    LibraryPhase, PairPhase, PairStatus, ProfilesAnswer, RequestKey, SeatWake, SpeedPhase, Stale,
    WakeStatus,
};
use punktfunk_core::client::{NativeClient, PairedHost, PqPin};
use punktfunk_core::PunktfunkError;

use super::logs::{upload_to_host, HostTarget};
use super::{profiles, rows, Service};
use crate::core::model::GameEntry;
use crate::services::library::{
    self, phrase, sentence, LibraryError, DEFAULT_MGMT_PORT, IMAGE_TYPES,
};
use crate::services::power::{self, PowerRights};
use crate::services::store::{self, shared};
use crate::services::{budget, screens};

/// Max time per tick to adopt art. Half a 60 Hz frame; a burst costs a visible beat, not a stall.
const ART_DRAIN_BUDGET: Duration = Duration::from_millis(8);

/// How long the covers that failed wait before their one retry.
const ART_RETRY_AFTER: Duration = Duration::from_secs(3);

/// What a finished pairing ceremony reports. The shell re-reads its rows from the document.
pub(super) struct PairOutcome {
    /// The `Pair` or `RequestAccess` this answers.
    pub(super) req: RequestKey,
    pub(super) name: String,
    pub(super) addr: String,
    pub(super) port: u16,
    pub(super) mgmt_port: Option<u16>,
    pub(super) mac: Vec<String>,
    pub(super) os: String,
    pub(super) result: Result<PairedHost, String>,
}

/// The pairings that ended and are not saved yet. The [`Service`] that serves next saves them,
/// so a client that makes a service per menu gives each the same list: a pairing can end while
/// no menu is up, and its host already lists this console.
#[derive(Clone, Default)]
pub struct Pairings(pub(super) Arc<Mutex<Vec<PairOutcome>>>);

/// One host the sweep will ask about. A struct rather than a tuple because five fields in a
/// row is exactly where positional access stops being readable.
#[derive(Default)]
pub(super) struct SweepTarget {
    pub(super) key: String,
    /// The record as saved when the sweep began: every address it is asked at.
    pub(super) host: trust::KnownHost,
    /// Where the host advertises on this network, asked before its saved address.
    pub(super) advert: Option<(String, u16)>,
    pub(super) mgmt: u16,
    pub(super) fingerprint: Option<[u8; 32]>,
    /// The host's ML-DSA-87 pin, which picks the certificates the management calls go out on.
    pub(super) pq: Option<PqPin>,
    /// Its last screens answer is older than [`screens::REFRESH_FLOOR`].
    pub(super) screens_due: bool,
    /// What it last let this console do to it.
    pub(super) rights: Option<PowerRights>,
}

/// One host's sweep answer: is it up, and (for a paired one) what it lets this console do to it
/// and which screens it offers. `screens` is `None` when this round did not ask, or has yet to.
#[derive(Clone)]
pub(super) struct Swept {
    pub(super) key: String,
    pub(super) online: bool,
    pub(super) rights: Option<PowerRights>,
    pub(super) screens: Option<Option<Targets>>,
    /// The record asked and where it answered, for [`Service::settle`].
    pub(super) asked: trust::KnownHost,
    pub(super) found: Answered,
}

/// One sweep of `targets`, the host in use first. `ask` tells how each answered, by its index, as
/// soon as that is known, and it goes to `tx` at once. Then a paired one that is up is asked for its
/// rights and screens (`more`), which go to `tx` in a second answer.
pub(super) fn sweep(
    targets: &[SweepTarget],
    tx: &Sender<Swept>,
    ask: impl FnOnce(&(dyn Fn(usize, &Answered) + Sync)) + Send,
    more: impl Fn(&SweepTarget, &str) -> (Option<PowerRights>, Option<Option<Targets>>),
) {
    let (up, answering) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            ask(&|i, found| {
                let t = &targets[i];
                let _ = tx.send(Swept {
                    key: t.key.clone(),
                    online: found.at.is_some(),
                    rights: t.rights.filter(|_| found.at.is_some()),
                    screens: None,
                    asked: t.host.clone(),
                    found: found.clone(),
                });
                if let Some((at, _)) = found.at.clone().filter(|_| t.fingerprint.is_some()) {
                    let _ = up.send((i, at));
                }
            });
        });
        let mut due = BTreeMap::new();
        while let Ok(first) = answering.recv() {
            due.extend([first]);
            while let Some((i, at)) = due.pop_first() {
                let (t, (rights, screens)) = (&targets[i], more(&targets[i], &at));
                let swept = Swept {
                    key: t.key.clone(),
                    online: true,
                    rights,
                    screens,
                    asked: t.host.clone(),
                    // The first answer says where.
                    found: Answered::default(),
                };
                if tx.send(swept).is_err() {
                    return;
                }
                due.extend(answering.try_iter());
            }
        }
    });
}

impl Service {
    /// Write a Screen row's pick on a worker, then read the host's rows back into the card. Only
    /// a refusal says anything: the pick itself shows once the rows come back.
    pub(super) fn set_screen(
        &self,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        pick: Pick,
        label: String,
    ) {
        // The console offers the section on paired hosts only, so a missing pin is a stale row.
        let Some(name) = shared::parse_fp(&fp_hex) else {
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let p256_cert = self.identity.0.clone();
        let console = self.handles.console.clone();
        let picked = self.picked_tx.clone();
        spawn("pf-console-screen", move || {
            if let Err(why) = screens::put_pick(&addr, mgmt, &p256_cert, &identity, pin, &pick) {
                tracing::warn!("console: screen pick {pick:?} refused: {why}");
                console.set_notice(pf_l10n::client::hostcard_action_failed(&label, why));
            }
            // Whatever the answer, the rows may have moved. A miss keeps the old ones up.
            if let Some(rows) = screens::fetch(&addr, mgmt, &identity, pin) {
                let _ = picked.send((fp_hex, rows));
            }
        });
    }

    /// Answers under `req`: the model drops a list or phase for any fetch but the one the shell
    /// is on. A row with no pin is not paired, and its library is not asked for. `profile` is who
    /// this console acts as on the host.
    pub(super) fn fetch_library(
        &mut self,
        addr: &str,
        port: u16,
        mgmt: u16,
        (fp_hex, profile): (&str, Option<String>),
        req: RequestKey,
    ) {
        // `Loading`, and the posters a superseded fetch left go.
        self.handles.library.begin_fetch();
        // Dropping the old receivers cancels them.
        self.art = None;
        // Unpinned, this console's certificate and the covers' fetches go to whoever answers.
        let Some(name) = shared::parse_fp(fp_hex) else {
            let phase = shelf_error(&LibraryError::NotPaired);
            self.handles.library.set_phase(&req, phase);
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let (addr, whole) = (addr.to_string(), budget::REQUEST);
        let rx = library::load_games_async(addr, port, mgmt, identity, pin, profile, whole);
        self.games = Some((req, rx));
    }

    pub(super) fn drain_games(&mut self) {
        let Some((_, rx)) = &self.games else { return };
        let Ok(loaded) = rx.try_recv() else { return };
        let Some((req, _)) = self.games.take() else {
            return;
        };
        let games = match loaded.result {
            Ok(games) => games,
            Err(e) => {
                tracing::warn!("console: library fetch failed: {e:?}");
                self.handles.library.set_phase(&req, shelf_error(&e));
                return;
            }
        };
        self.note_reachable(loaded.fingerprint, &loaded.host, loaded.port, true);
        self.overrides = (
            loaded
                .fingerprint
                .map(|fp| trust::hex(&fp))
                .unwrap_or_default(),
            games
                .iter()
                .filter_map(|g| Some((g.id.clone(), g.overrides.clone()?)))
                .collect(),
        );
        self.handles.library.set_games(&req, rows::to_model(&games));
        self.handles.library.set_stale(Stale::No);
        self.art = loaded.fingerprint.map(|pin| {
            let (host, mgmt, identity) = (loaded.host, loaded.mgmt_port, loaded.identity);
            // The same flag ends them: a newer library fetch drops the receiver.
            let cancelled = Arc::new(AtomicBool::new(false));
            let shelf = &self.handles.library;
            let at = (host.as_str(), mgmt);
            crate::services::art::answer_picture_asks(
                shelf, &games, at, &identity, pin, &cancelled,
            );
            spawn_art(host, mgmt, loaded.port, identity, pin, games, cancelled)
        });
    }

    pub(super) fn drain_art(&mut self) {
        let Some(rx) = &self.art else { return };
        // A budget keeps one tick short when a whole shelf of covers lands at once.
        let started = Instant::now();
        loop {
            if started.elapsed() >= ART_DRAIN_BUDGET {
                return;
            }
            let Some((id, bytes)) = rx.try_recv() else {
                return;
            };
            self.handles.library.push_art(id, bytes);
        }
    }

    /// What a new record learns at `addr:port`: the name of the saved record there that the
    /// advert names (with no advert, an unpinned placeholder's), else the advert's, then the
    /// advert's management port, MACs and OS.
    fn advert_facts(&self, addr: &str, port: u16) -> (String, Option<u16>, Vec<String>, String) {
        let advert = self.adverts().find(|d| d.addr == addr && d.port == port);
        let state = self.store.snapshot();
        let saved = state.known_hosts.iter().find(|h| {
            h.addr == addr
                && h.port == port
                && advert.map_or(h.fp_hex.is_empty(), |d| same_host(h, d))
        });
        let name = saved
            .map(|h| h.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| advert.map(|d| d.name.clone()))
            .unwrap_or_else(|| addr.to_string());
        let (mgmt_port, mac, os) = advert.map_or_else(
            || (None, Vec::new(), String::new()),
            |d| (d.mgmt_port, d.mac.clone(), d.os.clone()),
        );
        (name, mgmt_port, mac, os)
    }

    /// Run one pairing on its own thread: `ask` is the PIN ceremony or a request for access, and
    /// `wording` says to the player why it failed. Reports Busy under `req` now;
    /// [`Self::drain_pairings`] saves the host and reports Paired or Failed.
    pub(super) fn start_pair(
        &mut self,
        addr: String,
        port: u16,
        req: RequestKey,
        wording: fn(&PunktfunkError) -> String,
        ask: impl FnOnce(&str, u16, &(String, String)) -> Result<PairedHost, PunktfunkError>
            + Send
            + 'static,
    ) {
        let (name, mgmt_port, mac, os) = self.advert_facts(&addr, port);
        self.handles.console.set_pair(PairStatus {
            req: req.clone(),
            phase: PairPhase::Busy,
        });
        let ended = self.pairings.clone();
        let identity = self.identity.clone();
        spawn("pf-console-pair", move || {
            let result = ask(&addr, port, &identity).map_err(|e| {
                tracing::warn!(error = %e, "console: pairing failed");
                wording(&e)
            });
            ended.0.lock().unwrap().push(PairOutcome {
                req,
                name,
                addr,
                port,
                mgmt_port,
                mac,
                os,
                result,
            });
        });
    }

    /// Saves every pairing that ended with a pin, also one the player left before it ended. The
    /// shell shows only the answer to its newest request.
    pub(super) fn drain_pairings(&mut self) {
        let ended = std::mem::take(&mut *self.pairings.0.lock().unwrap());
        for outcome in ended {
            let req = outcome.req.clone();
            let phase = match outcome.result.clone() {
                Ok(paired) => {
                    tracing::info!("console: paired with {}:{}", outcome.addr, outcome.port);
                    let key = self.remember_paired(outcome, paired);
                    PairPhase::Paired { key }
                }
                Err(why) => PairPhase::Failed(why),
            };
            if self.handles.console.pair().req == req {
                self.handles.console.set_pair(PairStatus { req, phase });
            }
        }
    }

    /// Pairs with `addr:port` on this thread and saves the host: a scripted run that carries the
    /// host's PIN, with nobody at the pad to type it. The error is for the run's log.
    pub fn pair_now(
        &mut self,
        addr: &str,
        port: u16,
        pin: &str,
        device_name: &str,
    ) -> Result<(), PunktfunkError> {
        let (name, mgmt_port, mac, os) = self.advert_facts(addr, port);
        let identity = (self.identity.0.as_str(), self.identity.1.as_str());
        let pq = Some(store::pq_offer());
        let paired = NativeClient::pair(addr, port, identity, pq, pin, device_name, budget::PAIR)?;
        tracing::info!("console: paired with {addr}:{port}");
        let outcome = PairOutcome {
            req: RequestKey::default(),
            name,
            addr: addr.into(),
            port,
            mgmt_port,
            mac,
            os,
            result: Ok(paired),
        };
        self.remember_paired(outcome, paired);
        Ok(())
    }

    /// Saves a typed address by the shared store's rule (`trust::KnownHosts::add_answering`),
    /// once a worker has asked who answers there: [`Self::drain_typed`] takes the answer. The
    /// handshake proves the answerer holds the certificate it shows, so a saved host that
    /// answers gets the address on its card and pairs no second time.
    pub(super) fn save_host(&mut self, name: String, addr: String, port: u16) {
        let edit = HostEdit::typed(name, addr, port);
        let tx = self.typed_tx.clone();
        spawn("pf-console-typed", move || {
            let addr = edit.addr.as_deref().unwrap_or_default();
            let port = edit.port.unwrap_or_default();
            let who = NativeClient::probe_identity(addr, port, trust::ADD_PROBE_TIMEOUT);
            let _ = tx.send((edit, who.map(|fp| trust::hex(&fp))));
        });
    }

    pub(super) fn start_sweep(&mut self) {
        if self.sweep.is_some() {
            return;
        }
        let state = self.store.snapshot();
        let used = state.settings.default_host.as_ref();
        let mut saved: Vec<_> = state.known_hosts.iter().collect();
        saved.sort_by_key(|h| used.is_none() || h.id.as_ref() != used);
        let targets: Vec<SweepTarget> = saved
            .into_iter()
            .map(|h| {
                let key = shared::known_host_key(h);
                let screens_due = self
                    .screens
                    .get(&key)
                    .is_none_or(|(at, _)| at.elapsed() >= screens::REFRESH_FLOOR);
                let advert = self.adverts().find(|d| same_host(h, d));
                SweepTarget {
                    rights: self.rights.get(&key).copied(),
                    key,
                    host: h.shared.clone(),
                    advert: advert.map(|d| (d.addr.clone(), d.port)),
                    mgmt: h.mgmt_port.unwrap_or(DEFAULT_MGMT_PORT),
                    fingerprint: h.fingerprint(),
                    pq: h.pq(),
                    screens_due,
                }
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.last_sweep = Some(Instant::now());
        let (tx, rx) = std::sync::mpsc::channel();
        self.sweep = Some(rx);
        // Every host is asked at the same time: a thread that waits on a socket costs a console's
        // few cores nothing, and no host waits for a silent one. The TLS exchanges after an answer
        // do cost them, so those run on this thread, one host after another.
        spawn("pf-console-sweep", move || {
            let ask = |each: &(dyn Fn(usize, &Answered) + Sync)| {
                let hosts: Vec<_> = targets.iter().map(|t| t.host.clone()).collect();
                let advert = |h: &trust::KnownHost| {
                    let i = hosts.iter().position(|of| std::ptr::eq(of, h))?;
                    targets[i].advert.clone()
                };
                trust::ask_known(&hosts, &advert, budget::PROBE, each);
            };
            // Only a paired host has anything to say about power or screens, and only that
            // pairing's own access mask decides it.
            let more = |t: &SweepTarget, at: &str| {
                let certs = t.fingerprint.map(|name| store::mgmt_certs(name, t.pq));
                let rights = certs.and_then(|(identity, pin)| {
                    power::probe_rights(at, t.mgmt, identity, pin).ok()
                });
                let due = certs.filter(|_| t.screens_due);
                let screens = due.map(|(identity, pin)| screens::fetch(at, t.mgmt, identity, pin));
                (rights, screens)
            };
            sweep(&targets, &tx, ask, more);
        });
    }

    pub(super) fn drain_sweep(&mut self) {
        let Some(rx) = &self.sweep else { return };
        let mut done = false;
        loop {
            match rx.try_recv() {
                Ok(s) => {
                    // A sweep repeats what is already shown far more often than it changes it.
                    if let Some(answer) = s.screens {
                        let old = self
                            .screens
                            .insert(s.key.clone(), (Instant::now(), answer.clone()));
                        self.rows_dirty |= old.map(|(_, t)| t) != Some(answer);
                    }
                    self.swept.push((s.asked, s.found));
                    let was_online = self.reachable.insert(s.key.clone(), s.online);
                    let old_rights = match s.rights {
                        Some(r) => self.rights.insert(s.key, r),
                        None => self.rights.remove(&s.key),
                    };
                    self.rows_dirty |= was_online != Some(s.online) || old_rights != s.rights;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        if done {
            self.sweep = None;
            let swept = std::mem::take(&mut self.swept);
            self.settle(swept);
        }
    }

    /// Record what some other exchange already proved about the host named `fingerprint` at
    /// `addr:port`, so the pip never sits behind evidence the app has in hand. The record is
    /// found by the pin first ([`shared::resolve`]): a dual-boot box's systems share an address.
    fn note_reachable(
        &mut self,
        fingerprint: Option<[u8; 32]>,
        addr: &str,
        port: u16,
        online: bool,
    ) {
        let state = self.store.snapshot();
        let fp_hex = fingerprint.as_ref().map(trust::hex).unwrap_or_default();
        let key = shared::resolve(&state.known_hosts, &fp_hex, addr, port).map_or_else(
            || shared::host_key(&fp_hex, addr, port),
            |i| shared::known_host_key(&state.known_hosts[i]),
        );
        self.rows_dirty |= self.reachable.insert(key, online) != Some(online);
    }

    /// Wakes the saved host of the row `key` and waits for it on a thread of its own, by the wait
    /// every client shares ([`connect::wake_and_wait_with`]). Each tick lands under `req`, on the
    /// card the shell raised as it sent the `Wake`. A host that came up goes to
    /// [`Self::drain_woken`]; one that timed out leaves its card up for Retry, a new `Wake`.
    pub(super) fn start_wake(&mut self, key: &str, then_connect: bool, req: RequestKey) {
        self.stop();
        let Some(row) = self.rows().into_iter().find(|r| r.key == key) else {
            return;
        };
        let card = WakeStatus {
            req,
            key: row.key,
            name: row.name,
            seconds: 0,
            timed_out: false,
            online: false,
            then_connect,
        };
        let saved = self.store.with(|s| {
            let i = shared::find_known(&s.known_hosts, key)?;
            Some(s.known_hosts[i].shared.clone())
        });
        let Some(host) = saved.filter(|h| !h.mac.is_empty()) else {
            self.notice(pf_l10n::console::console_dial_no_wake_address(&card.name));
            // Nothing to send: end the card the shell opened.
            self.handles.console.set_wake(Some(WakeStatus {
                timed_out: true,
                ..card
            }));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.wake_cancel = Some(cancel.clone());
        let (heard, advert) = std::sync::mpsc::channel();
        if let Some(d) = self.adverts().find(|d| same_host(&host, d)) {
            let _ = heard.send((d.addr.clone(), d.port));
        }
        self.waking = Some((host.clone(), heard));
        let (console, woken) = (self.handles.console.clone(), self.woken_tx.clone());
        spawn("pf-console-wake", move || {
            let target = connect::HostTarget::from(&host);
            // The wait sends its first packet after its first probe, and a host that sleeps spends
            // all of that one.
            wol::wake(&target.mac, target.addr.parse().ok());
            let mut seconds = 0;
            let each = |tick: &connect::WakeTick| {
                // The shell closed a cancelled wake's card, so no later tick lands on one.
                if cancel.load(Ordering::SeqCst) {
                    return false;
                }
                seconds = tick.seconds as u32;
                console.set_wake(Some(WakeStatus {
                    seconds,
                    timed_out: tick.outcome == Some(WakeOutcome::TimedOut),
                    ..card.clone()
                }));
                true
            };
            let advert = || advert.try_iter().last();
            let probe = budget::PROBE;
            let ended = connect::wake_and_wait_with(&target, Some(&host), probe, advert, each);
            if let Woken::At(at) = ended {
                let found = Answered {
                    at: Some((at.addr, at.port)),
                    who: None,
                };
                let status = WakeStatus {
                    seconds,
                    online: true,
                    ..card
                };
                let _ = woken.send((host, found, status));
            }
        });
    }

    /// Moves a woken host to where it answered. Its online status waits in [`Service::woke`] for
    /// the rows that carry that address: the shell dials the row.
    pub(super) fn drain_woken(&mut self) {
        while let Ok((host, found, status)) = self.woken.try_recv() {
            self.settle(vec![(host, found)]);
            self.woke = Some(status);
        }
    }

    pub(super) fn host_action(
        &self,
        addr: String,
        mgmt: u16,
        fp_hex: &str,
        host_name: String,
        action_id: String,
        label: String,
    ) {
        // The shell offers power rows on paired hosts only, so a missing pin is a stale row.
        let Some(name) = shared::parse_fp(fp_hex) else {
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let console = self.handles.console.clone();
        // A 202 is the last word: the host ends every session and acts a second later, so
        // there is nothing to poll and nothing to undo.
        spawn("pf-console-hostaction", move || {
            let api = library::host_api(&addr, mgmt, &identity, pin);
            let sent = agent_within(&identity, pin, budget::limits(budget::REQUEST))
                .and_then(|https| host_actions::request(&api, &https, &action_id)?.ok());
            match sent {
                Ok(_) => {
                    tracing::info!("console: {host_name} accepted {action_id}");
                    let said = pf_l10n::client::hostcard_action_sent_body(&host_name, &label);
                    console.set_answer(said, true);
                }
                Err(e) => {
                    let why = phrase(&sentence(&e));
                    tracing::warn!("console: {host_name} refused {action_id}: {why}");
                    console.set_answer(pf_l10n::client::hostcard_action_failed(&label, why), false);
                }
            }
        });
    }

    /// Upload this console's log to one host.
    pub(super) fn send_logs(&self, addr: String, mgmt: u16, fp_hex: &str, host_name: String) {
        // The shell offers the row on paired hosts only, so a missing pin is a stale row.
        let Some(name) = shared::parse_fp(fp_hex) else {
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let target = HostTarget {
            name: host_name,
            addr,
            mgmt_port: mgmt,
            identity,
            pin,
        };
        let build = self.client.build.clone();
        let console = self.handles.console.clone();
        spawn("pf-console-sendlogs", move || {
            let (Ok(line) | Err(line)) = upload_to_host(&target, &build);
            console.set_notice(line);
        });
    }

    /// Measure the path to one host and report phases. Shell has already raised takeover. The
    /// pin the dial changed comes back for [`Self::service`] to keep on the host's record,
    /// whatever the measurement does.
    pub(super) fn speed_test(
        &self,
        key: String,
        addr: String,
        port: u16,
        fp_hex: &str,
        host_name: String,
    ) {
        use crate::session::probe::{dial_speed_probe, run_speed_probe};
        let identity = self.identity.clone();
        let video_caps = self.client.video_caps;
        let device = self.client.device_name.clone();
        let pin = shared::parse_fp(fp_hex);
        let held = pin.and_then(|name| self.store.with(|s| s.pq_of(&name)));
        let kept = self.pq_kept_tx.clone();
        let console = self.handles.console.clone();
        spawn("pf-console-speedtest", move || {
            // `Measuring` raises the takeover; every poll after it feeds the shell's graph.
            console.advance_speed(&key, SpeedPhase::Measuring);
            let client = dial_speed_probe(
                (&addr, port),
                device,
                identity,
                pin,
                store::pq_trust(held),
                video_caps,
                budget::SPEED_TEST,
            );
            let phase = match client {
                Ok(client) => {
                    if let (Some(name), Some(changed)) = (pin, client.pq_pin) {
                        let _ = kept.send((name, changed));
                    }
                    run_speed_probe(&client, |kbps| {
                        console.advance_speed(&key, SpeedPhase::Progress { kbps });
                    })
                }
                Err(e) => {
                    tracing::warn!("console: speed test on {host_name} failed: {e:#}");
                    let start_failed = pf_l10n::client::speedtest_start_failed();
                    SpeedPhase::Failed(crate::core::errors::friendly(&e, start_failed))
                }
            };
            console.advance_speed(&key, phase);
        });
    }

    /// The box's profiles for the picker, answered under its pin off the menu thread. The shell
    /// asks again every 2 s while a seat comes up.
    pub(super) fn fetch_profiles(&self, addr: String, mgmt: u16, fp_hex: String) {
        let console = self.handles.console.clone();
        // The shell asks paired hosts only.
        let Some(name) = shared::parse_fp(&fp_hex) else {
            let not_paired = phrase(&sentence(&LibraryError::NotPaired));
            console.set_profiles(&fp_hex, ProfilesAnswer::Failed(not_paired));
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        spawn("pf-console-profiles", move || {
            let api = library::host_api(&addr, mgmt, &identity, pin);
            let listed = agent_within(&identity, pin, budget::limits(budget::REQUEST))
                .and_then(|https| enumerate(&api, &https));
            let answer = match listed {
                Ok(Some(listed)) => ProfilesAnswer::Listed(listed),
                Ok(None) => ProfilesAnswer::NoProfiles,
                Err(e) => {
                    tracing::info!(%addr, error = ?e, "console: profile list did not load");
                    ProfilesAnswer::Failed(phrase(&sentence(&e)))
                }
            };
            console.set_profiles(&fp_hex, answer);
        });
    }

    /// A profile's picture for the faces the shell draws: this console's copy, then the host's.
    /// With neither, the initials stay.
    pub(super) fn fetch_avatar(&self, addr: String, mgmt: u16, fp_hex: &str, url: String) {
        // The shell asks paired hosts only.
        let Some(name) = shared::parse_fp(fp_hex) else {
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let dir = crate::services::art::picture_dir(fp_hex);
        let console = self.handles.console.clone();
        spawn("pf-console-avatar", move || {
            let read = || {
                let api = library::host_api(&addr, mgmt, &identity, pin);
                let https = agent_within(&identity, pin, budget::limits(budget::REQUEST))?;
                fetch_host_art(&api, &https, &url, &IMAGE_TYPES)
            };
            let show = |bytes| console.set_avatar(&url, bytes);
            if let Err(e) = profiles::load_picture(&dir, &url, read, show) {
                tracing::debug!("console: picture {url}: {e:?}");
            }
        });
    }

    /// Start a profile's stopped seat. The shell polls the list until it is up; a seat that does
    /// not start ends its wait, with why.
    pub(super) fn wake_profile(&self, addr: String, mgmt: u16, fp_hex: String, id: String) {
        let Some(name) = shared::parse_fp(&fp_hex) else {
            return;
        };
        let (identity, pin) = self.mgmt_certs(name);
        let console = self.handles.console.clone();
        spawn("pf-console-wakeseat", move || {
            let api = library::host_api(&addr, mgmt, &identity, pin);
            let woken = agent_within(&identity, pin, budget::limits(budget::REQUEST))
                .and_then(|https| start_seat(&api, &https, &id)?.ok());
            if let Err(e) = woken {
                tracing::info!(%addr, %id, error = ?e, "console: profile seat did not wake");
                // A 403 reads as `NotPaired`. The shell wakes seats on paired hosts only, so
                // here it is the host's refusal.
                let answer = match e {
                    LibraryError::NotPaired => SeatWake::Refused,
                    e => SeatWake::Failed(phrase(&sentence(&e))),
                };
                console.set_seat_wake(&fp_hex, &id, answer);
            }
        });
    }
}

/// What the shelf shows for a library that did not load.
fn shelf_error(e: &LibraryError) -> LibraryPhase {
    LibraryPhase::Error {
        title: pf_l10n::client::lib_load_failed().into(),
        body: sentence(e),
        can_retry: e.can_retry(),
        pair: e.needs_pairing(),
    }
}

/// Runs `work` on a thread named `name`. A thread that can't start drops its work.
fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .ok();
}

/// Fetch every title's poster in the background and hand the shell its bytes. One agent for
/// the whole run, so the covers cost one mTLS handshake rather than one each.
///
/// The shell decodes on its own worker, only the covers near the cursor, and caps how many it
/// holds. A cover decoded here bypasses that cap, so a large library would sit in memory whole.
///
/// Disk first (`services::art`), so a shelf opened again fetches no cover twice. The covers go
/// out on the pin the library list was fetched under.
fn spawn_art(
    addr: String,
    mgmt: u16,
    port: u16,
    identity: (String, String),
    pin: [u8; 32],
    games: Vec<GameEntry>,
    cancelled: Arc<AtomicBool>,
) -> ArtReceiver {
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    let worker_cancel = cancelled.clone();
    spawn("pf-console-art", move || {
        let limits = budget::limits(budget::REQUEST);
        let Ok(https) = agent_within(&identity, pin, limits) else {
            return;
        };
        let api = library::host_api(&addr, mgmt, &identity, pin);
        let mut cache = crate::services::art::CoverCache::new(&addr, port);
        let mut fetch = |game: &GameEntry| {
            cache.cached(&game.id).or_else(|| {
                // Portrait, then header, then hero.
                [&game.art.portrait, &game.art.header, &game.art.hero]
                    .into_iter()
                    .flatten()
                    .find_map(|path| match library::fetch_art(&api, &https, path) {
                        // What the cache kept, not what came over the wire; bytes nothing
                        // here can decode fall through to the next kind of art.
                        Ok(bytes) => cache.store(&game.id, bytes),
                        Err(e) => {
                            tracing::debug!("console: art {path} for {}: {e:?}", game.id);
                            None
                        }
                    })
            })
        };
        // False once the shelf moved on: its channel closed, or it was cancelled.
        let send = |id: String, bytes: Vec<u8>| {
            !worker_cancel.load(Ordering::Relaxed) && tx.send((id, bytes)).is_ok()
        };
        let mut missed = Vec::new();
        for game in games {
            if worker_cancel.load(Ordering::Relaxed) {
                return;
            }
            match fetch(&game) {
                Some(bytes) => {
                    if !send(game.id, bytes) {
                        return;
                    }
                }
                None => missed.push(game),
            }
        }
        // A cover no candidate answered gets one more pass once the rest are in: a Wi-Fi
        // hiccup must not leave a title blank for the session.
        missed.retain(|g| {
            [&g.art.portrait, &g.art.header, &g.art.hero]
                .iter()
                .any(|p| p.is_some())
        });
        if missed.is_empty() {
            return;
        }
        std::thread::sleep(ART_RETRY_AFTER);
        for game in missed {
            if let Some(bytes) = fetch(&game) {
                if !send(game.id, bytes) {
                    return;
                }
            }
        }
    });
    ArtReceiver { rx, cancelled }
}

/// Covers as a shelf's art worker sends them. Dropping it stops that worker and the shelf's
/// picture workers.
pub(super) struct ArtReceiver {
    rx: Receiver<(String, Vec<u8>)>,
    cancelled: Arc<AtomicBool>,
}

impl ArtReceiver {
    fn try_recv(&self) -> Option<(String, Vec<u8>)> {
        self.rx.try_recv().ok()
    }
}

impl Drop for ArtReceiver {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

//! The console service: the models the shell reads, and the commands it raises back.
//!
//! The shell never touches the network or the disk — it writes a [`ConsoleCmd`] and reads a
//! snapshot. Everything here either answers one of those commands or keeps the home
//! carousel's rows current, and all of it runs on the menu thread's tick except the blocking
//! parts, which go to a worker exactly as the desktop's `clients/session/src/console.rs` does.
//!
//! `rows` maps the document and what the network said into the shell's rows, `records` edits
//! the document, `workers` holds every thread a command starts, and this file dispatches. What
//! a console cannot answer it says so about rather than faking: it has no per-host clipboard
//! flag and no platform-native screens, so those commands log and (where the shell is waiting
//! on something) post a notice.
mod logs;
mod profiles;
mod records;
mod rows;
#[cfg(test)]
mod tests;
mod workers;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_client_core::display_targets::{Pick, Targets};
use pf_client_core::host_list::same_host;
use pf_client_core::library::GameOverrides;
use pf_client_core::trust::{self, Answered, HostEdit};
use pf_console_ui::{ConsoleCmd, ConsoleHandles, RequestKey, WakeStatus};
use punktfunk_core::client::{NativeClient, PqPin};
use punktfunk_core::PunktfunkError;

use crate::services::budget;
use crate::services::discovery::{self, DiscoveredHost, Discovery};
use crate::services::library::GamesLoaded;
use crate::services::power::PowerRights;
use crate::services::store::console::ConsoleStore;
use crate::services::store::{self, shared};

pub use workers::Pairings;
use workers::{ArtReceiver, Swept};

/// How often every row is re-probed for its presence pip. Ten seconds is the desktop's
/// cadence; a console probes sequentially on one thread rather than in parallel, so the sweep
/// itself is the slow part, not the interval.
const SWEEP_EVERY: Duration = Duration::from_secs(10);

/// How often [`Service::tick`] does its work. The desktop's service loop runs at this cadence on
/// its own thread; here it shares the render loop, and rebuilding the rows means cloning the
/// document and allocating a `Vec<HostRow>` — sixty times a second on a console, for a
/// list that only changes when mDNS says so. Input is still handled every frame.
const SERVICE_EVERY: Duration = Duration::from_millis(100);

/// What the client the service runs in hands it at start.
pub struct Client {
    /// What a host that does not know this device lists its speed test as.
    pub device_name: String,
    /// The first line of a log bundle a host receives: the app and its build.
    pub build: String,
    /// The third-party notices the client ships, deflated, for the Licences screen.
    pub notices: &'static [u8],
    /// The video caps bits (`quic::VIDEO_CAP_*`) the client's streams offer. A speed test
    /// measures the cipher they pick.
    pub video_caps: u8,
    /// Where adverts come from. `None`: the carousel shows saved hosts only.
    pub browse: Option<Box<dyn Browse>>,
}

/// A browse for hosts on the local network. The crate's [`Discovery`] is one. A client whose
/// platform browses mDNS for it (a TV) hands its own.
pub trait Browse {
    /// The adverts heard since the last call.
    fn poll(&mut self) -> Vec<DiscoveredHost>;
    /// Folds what a poll heard into the live adverts, each with when it was last heard, and
    /// drops the ones gone stale; `true` when the list changed. By default an advert goes
    /// [`discovery::ADVERT_FOR`] after it was last heard ([`discovery::hear`]). A browse that
    /// starts over on a timer drops instead what its settled round did not hear.
    fn hear(
        &self,
        heard: &mut Vec<(DiscoveredHost, Instant)>,
        arrived: Vec<DiscoveredHost>,
        now: Instant,
    ) -> bool {
        discovery::hear(heard, arrived, now)
    }
    /// Starts looking for hosts from scratch: the player asked.
    fn rescan(&mut self) {}
}

impl Browse for Discovery {
    fn poll(&mut self) -> Vec<DiscoveredHost> {
        Discovery::poll(self)
    }
}

pub struct Service {
    handles: ConsoleHandles,
    pub store: Arc<ConsoleStore>,
    identity: (String, String),
    client: Client,
    /// Live adverts, one per `addr:port`, each with when it was last heard.
    discovered: Vec<(DiscoveredHost, Instant)>,
    /// Row key → last probe answer, and what that host offers. Both survive a sweep so a pip
    /// does not blink off while the next round runs.
    reachable: HashMap<String, bool>,
    rights: HashMap<String, PowerRights>,
    /// Row key → when its screens were last asked for, and the answer (`None`: no section).
    screens: HashMap<String, (Instant, Option<Targets>)>,
    /// Rows a pick's worker read back, under the row key.
    picked_tx: Sender<(String, Targets)>,
    picked: Receiver<(String, Targets)>,
    /// ML-DSA-87 pins a speed test's dial changed, under the host's name, for the store.
    pq_kept_tx: Sender<([u8; 32], PqPin)>,
    pq_kept: Receiver<([u8; 32], PqPin)>,
    sweep: Option<Receiver<Swept>>,
    last_sweep: Option<Instant>,
    /// What the sweep in flight asked and found, settled when it ends.
    swept: Vec<(trust::KnownHost, Answered)>,
    /// Typed addresses and the certificate that answered at each, from [`Self::save_host`].
    typed_tx: Sender<(HostEdit, Option<String>)>,
    typed: Receiver<(HostEdit, Option<String>)>,
    /// When [`Self::tick`] last did its work — see [`SERVICE_EVERY`].
    last_tick: Option<Instant>,
    rows_revision: Option<u64>,
    rows_dirty: bool,
    /// The library fetch in flight and the `FetchLibrary` it answers.
    games: Option<(RequestKey, Receiver<GamesLoaded>)>,
    /// The pin of the host whose library loaded last, and what that host set per game id.
    overrides: (String, HashMap<String, GameOverrides>),
    /// Covers as they arrive, encoded — see [`workers::spawn_art`].
    art: Option<ArtReceiver>,
    /// The pairings this service saves; see [`Pairings`].
    pub pairings: Pairings,
    /// The waiting `RequestAccess` and the flag a `CancelPair` under its key sets.
    pair_cancel: Option<(RequestKey, Arc<AtomicBool>)>,
    /// Set for the wake worker to see; taking it is how a cancel or a second wake stops it.
    wake_cancel: Option<Arc<AtomicBool>>,
    /// The host being woken, and where its worker hears of the addresses it advertises from.
    waking: Option<(trust::KnownHost, Sender<(String, u16)>)>,
    /// A woken host as it was saved, where it answered and its online status, from the worker.
    woken_tx: Sender<(trust::KnownHost, Answered, WakeStatus)>,
    woken: Receiver<(trust::KnownHost, Answered, WakeStatus)>,
    /// A woken host's online status, until the rows with the address it answered at are out.
    woke: Option<WakeStatus>,
    /// The console's input test is up: the menu loop feeds it the pads instead of menu moves.
    pad_test: bool,
    /// The controller it tests, as its `PadInfo::id`; `None` tests whichever drives the console.
    tested_pad: Option<String>,
}

impl Service {
    pub fn new(
        handles: ConsoleHandles,
        store: Arc<ConsoleStore>,
        identity: (String, String),
        client: Client,
    ) -> Self {
        // A host can leave without passing through this service — a reset or torn
        // `settings.json`, an address changed elsewhere — so its covers are reconciled on every
        // bring-up, not only when a host is forgotten here.
        store.with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        let (picked_tx, picked) = std::sync::mpsc::channel();
        let (pq_kept_tx, pq_kept) = std::sync::mpsc::channel();
        let (typed_tx, typed) = std::sync::mpsc::channel();
        let (woken_tx, woken) = std::sync::mpsc::channel();
        Self {
            handles,
            store,
            identity,
            client,
            discovered: Vec::new(),
            reachable: HashMap::new(),
            rights: HashMap::new(),
            screens: HashMap::new(),
            picked_tx,
            picked,
            pq_kept_tx,
            pq_kept,
            sweep: None,
            last_sweep: None,
            swept: Vec::new(),
            typed_tx,
            typed,
            last_tick: None,
            rows_revision: None,
            rows_dirty: true,
            games: None,
            overrides: (String::new(), HashMap::new()),
            art: None,
            pairings: Pairings::default(),
            pair_cancel: None,
            wake_cancel: None,
            waking: None,
            woken_tx,
            woken,
            woke: None,
            pad_test: false,
            tested_pad: None,
        }
    }

    /// Whether the console's input test is on; see [`ConsoleCmd::PadTest`].
    pub fn pad_test(&self) -> bool {
        self.pad_test
    }

    /// The controller the input test names, as its `PadInfo::id`.
    pub fn tested_pad(&self) -> Option<&str> {
        self.tested_pad.as_deref()
    }

    /// One menu tick: fold in whatever the background answered, start a sweep if one is due,
    /// serve the shell's commands, and publish the rows.
    pub fn tick(&mut self) {
        // Commands are the one thing that must not wait for the cadence: they are a button
        // press, and the shell shows nothing until one is served.
        for cmd in self.handles.bus.drain() {
            self.rows_dirty = true;
            self.handle(cmd);
        }
        // Served commands' edits show this tick, not the next service one.
        if self.last_tick.is_none_or(|t| t.elapsed() >= SERVICE_EVERY) {
            self.last_tick = Some(Instant::now());
            self.service();
        }
        self.publish_rows();
        if let Some(status) = self.woke.take() {
            self.handles.console.set_wake(Some(status));
        }
    }

    /// The background's answers, on the service cadence: adverts, sweeps, games, art, pairing, a
    /// woken host, the rows a screen pick read back, and the ML-DSA-87 pins a speed test's dial
    /// changed.
    fn service(&mut self) {
        self.hear_adverts();
        self.drain_sweep();
        self.drain_typed();
        self.drain_games();
        self.drain_art();
        self.drain_pairings();
        self.drain_woken();
        for (key, rows) in self.picked.try_iter() {
            self.screens.insert(key, (Instant::now(), Some(rows)));
            self.rows_dirty = true;
        }
        self.keep_pq_pins();
        if self.last_sweep.is_none_or(|t| t.elapsed() >= SWEEP_EVERY) {
            self.start_sweep();
        }
    }

    /// Folds what the browse heard into the live adverts, teaches each advert's saved host what it
    /// carries, and tells a wake where its host advertises from.
    fn hear_adverts(&mut self) {
        let Some(browse) = self.client.browse.as_mut() else {
            return;
        };
        let arrived = browse.poll();
        if let Some((waking, heard)) = &self.waking {
            for d in arrived.iter().filter(|d| same_host(waking, d)) {
                let _ = heard.send((d.addr.clone(), d.port));
            }
        }
        for host in &arrived {
            self.store.edit(|state| {
                let mut changed = false;
                for h in state.known_hosts.iter_mut().filter(|h| same_host(h, host)) {
                    changed |= records::learn_advert(h, host);
                }
                changed
            });
        }
        self.rows_dirty |= browse.hear(&mut self.discovered, arrived, Instant::now());
    }

    /// Hands the shell fresh rows when an input changed: the document (its revision, bumped by
    /// every store edit) or this service's own state (`rows_dirty`).
    fn publish_rows(&mut self) {
        let revision = self.store.revision();
        if self.rows_dirty || self.rows_revision != Some(revision) {
            self.handles.console.set_hosts(self.rows());
            self.rows_revision = Some(revision);
            self.rows_dirty = false;
        }
    }

    /// Stop everything this service started. The wake worker is the only one that would
    /// outlive the menu — the rest end when their receiver drops with `self`.
    pub fn stop(&mut self) {
        if let Some(cancel) = self.wake_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.waking = None;
        self.keep_pq_pins();
    }

    fn handle(&mut self, cmd: ConsoleCmd) {
        match cmd {
            ConsoleCmd::FetchLibrary {
                addr,
                port,
                mgmt,
                fp_hex,
                req,
                ..
            } => self.fetch_library(&addr, port, mgmt, &fp_hex, req),
            ConsoleCmd::Pair {
                addr,
                port,
                pin,
                device_name,
                req,
            } => {
                let wording = trust::pair_error_message;
                self.start_pair(addr, port, req, wording, move |addr, port, id| {
                    NativeClient::pair(
                        addr,
                        port,
                        (&id.0, &id.1),
                        Some(store::pq_offer()),
                        &pin,
                        &device_name,
                        budget::PAIR,
                    )
                });
            }
            // The host parks this console until its operator approves it or a `CancelPair` under
            // `req` withdraws it, held to its record's ML-DSA-87 pin or, with no record, to its
            // advert's. Never streams. The shell offers a request only for a row with a pin.
            ConsoleCmd::RequestAccess {
                addr,
                port,
                fp_hex,
                device_name,
                req,
            } => {
                let pin = shared::parse_fp(&fp_hex);
                let held = pin.and_then(|name| {
                    let named = self.store.with(|s| s.named(&name).map(|h| h.pq()));
                    named.unwrap_or_else(|| self.advertised_pq(&fp_hex).map(PqPin::Pending))
                });
                let console = self.handles.console.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                self.pair_cancel = Some((req.clone(), cancel.clone()));
                let wording = trust::access_error_message;
                self.start_pair(addr, port, req, wording, move |addr, port, id| {
                    let pin = pin.ok_or(PunktfunkError::InvalidArg("fingerprint"))?;
                    NativeClient::request_access(
                        addr,
                        port,
                        (&id.0, &id.1),
                        Some(&store::pq_trust(held)),
                        pin,
                        &device_name,
                        budget::HOST_WAIT,
                        Some(cancel),
                        Some(&|code| console.set_device_code(code)),
                    )
                });
            }
            // The Pair screen closed as it sent this, so the failure the withdrawal ends in
            // lands on no screen.
            ConsoleCmd::CancelPair { req } => {
                if let Some((_, cancel)) = self.pair_cancel.take_if(|(r, _)| *r == req) {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            ConsoleCmd::SendLogs {
                addr,
                mgmt,
                fp_hex,
                host_name,
            } => self.send_logs(addr, mgmt, &fp_hex, host_name),
            ConsoleCmd::HostAction {
                addr,
                mgmt,
                fp_hex,
                host_name,
                action_id,
                label,
            } => self.host_action(addr, mgmt, &fp_hex, host_name, action_id, label),
            ConsoleCmd::SaveHost { name, addr, port } => self.save_host(name, addr, port),
            ConsoleCmd::UpdateHost {
                key,
                name,
                addr,
                port,
            } => self.update_host(&key, name, addr, port),
            ConsoleCmd::AddHostAddress { key, addr, port } => {
                self.edit_addresses(&key, |h| h.give_addr(&addr, port))
            }
            ConsoleCmd::RemoveHostAddress { key, addr, port } => {
                self.edit_addresses(&key, |h| h.remove_addr(&addr, port))
            }
            ConsoleCmd::UseHostAddress { key, addr, port } => {
                self.edit_addresses(&key, |h| h.move_to(&addr, port))
            }
            ConsoleCmd::ForgetHost { key } => self.forget_host(&key),
            ConsoleCmd::Wake {
                key,
                then_connect,
                req,
            } => self.start_wake(&key, then_connect, req),
            // The shell closed the card as it sent this; clearing the slot here would close the
            // card of a `Wake` queued behind it.
            ConsoleCmd::CancelWake => self.stop(),
            // The Rescan tile: look for hosts from scratch, and ask the saved ones who is up.
            ConsoleCmd::Probe => {
                if let Some(browse) = self.client.browse.as_mut() {
                    browse.rescan();
                }
                self.start_sweep();
            }
            ConsoleCmd::SpeedTest {
                key,
                addr,
                port,
                fp_hex,
                host_name,
            } => self.speed_test(key, addr, port, &fp_hex, host_name),
            // The pad grants and rumble tests are Android's `InputDevice` API.
            ConsoleCmd::PadAction { action, .. } => {
                tracing::info!("console: no pad action {action} on this console");
            }
            ConsoleCmd::UnpairHost { key } => self.unpair_host(&key),
            ConsoleCmd::SavePreset {
                id,
                name,
                overrides,
            } => {
                self.save_preset(id, name, overrides);
            }
            ConsoleCmd::DeletePreset { id } => self.delete_preset(&id),
            ConsoleCmd::LoadLicenses => {
                let text = notices_text(self.client.notices);
                self.handles
                    .console
                    .set_licenses(vec![pf_console_ui::LicenseSection {
                        heading: pf_l10n::client::about_third_party_heading().into(),
                        text,
                    }]);
            }
            // Bind (or clear) one title's profile — the shell's "Profile" row on a
            // cover. The host half of the key is what addresses the record; the catalog itself
            // is only ever written by the per-game screen, so an id naming nothing is refused
            // rather than stored.
            ConsoleCmd::BindPreset {
                key,
                game: Some(game),
                preset_id: profile_id,
            } => self.bind_game_preset(&key, &game, profile_id.as_deref()),
            // The host's own default binding (`KnownHost::profile_id`); `None` clears it.
            ConsoleCmd::BindPreset {
                key,
                game: None,
                preset_id: profile_id,
            } => self.bind_host_profile(&key, profile_id),
            // Presentation only: which profiles ride as cards behind the host's tile.
            ConsoleCmd::SetPin {
                key,
                preset_id,
                pin,
            } => self.set_pin(&key, preset_id, pin),
            // The host profile picker, on a console whose shell turns it on
            // (`ConsoleOptions::profiles`).
            ConsoleCmd::FetchProfiles { addr, mgmt, fp_hex } => {
                self.fetch_profiles(addr, mgmt, fp_hex);
            }
            ConsoleCmd::FetchAvatar {
                addr,
                mgmt,
                fp_hex,
                url,
            } => self.fetch_avatar(addr, mgmt, &fp_hex, url),
            ConsoleCmd::WakeProfile {
                addr,
                mgmt,
                fp_hex,
                id,
            } => self.wake_profile(addr, mgmt, fp_hex, id),
            ConsoleCmd::SetProfile { key, profile } => self.set_profile(&key, profile),
            ConsoleCmd::PadTest { on, pad } => (self.pad_test, self.tested_pad) = (on, pad),
            ConsoleCmd::SetScreen {
                addr,
                mgmt,
                fp_hex,
                screen,
                topology,
                label,
                ..
            } => self.set_screen(addr, mgmt, fp_hex, Pick { screen, topology }, label),
            // Nothing to do: no status client (Resume badges stay off), no clipboard, no prompt
            // here, no title is endable or installable (`rows::to_model`), no shelf hides a
            // title, no card offers a Keep address row, no row is `local`, no updater runs, and the
            // device's own power is not offered.
            ConsoleCmd::RefreshRunning { .. }
            | ConsoleCmd::SetClipboard { .. }
            | ConsoleCmd::PromptAnswer { .. }
            | ConsoleCmd::EndGame { .. }
            | ConsoleCmd::Install { .. }
            | ConsoleCmd::SetHidden { .. }
            | ConsoleCmd::FetchHidden { .. }
            | ConsoleCmd::SetKeepAddress { .. }
            | ConsoleCmd::LaunchLocal { .. }
            | ConsoleCmd::PadSession { .. }
            | ConsoleCmd::LeavePadSession { .. }
            | ConsoleCmd::AppUpdate(_)
            | ConsoleCmd::DevicePower { .. } => {}
        }
    }

    fn notice(&self, text: String) {
        self.handles.console.set_notice(text);
    }

    /// The identity and pin a management call to the host named `name` goes out with, from the
    /// pin its record holds ([`store::mgmt_certs`]).
    fn mgmt_certs(&self, name: [u8; 32]) -> ((String, String), [u8; 32]) {
        let held = self.store.with(|s| s.pq_of(&name));
        let (identity, pin) = store::mgmt_certs(name, held);
        (identity.clone(), pin)
    }

    /// What the host named `fp_hex` set for `game`, from its library as this menu loaded it.
    pub fn game_overrides(&self, fp_hex: &str, game: &str) -> Option<GameOverrides> {
        let (host, games) = &self.overrides;
        if trust::same_pin(host, fp_hex) != Some(true) {
            return None;
        }
        games.get(game).cloned()
    }
}

/// The Licences screen's text: the client's deflated notices, inflated.
fn notices_text(deflated: &[u8]) -> String {
    match miniz_oxide::inflate::decompress_to_vec(deflated) {
        Ok(bytes) => String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        Err(e) => {
            tracing::warn!("console: notices did not inflate: {e:?}");
            pf_l10n::client::about_notices_unavailable().into()
        }
    }
}

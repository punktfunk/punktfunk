//! Shared native (`punktfunk/1`) pairing state: the on-demand arming PIN, the persistent
//! paired-clients store, and the delegated-approval queue. One [`NativePairing`] handle is
//! shared by the QUIC accept loop ([`crate::native`]) and the management API ([`crate::mgmt`]),
//! so an operator can arm pairing and read the PIN from the web console.
//!
//! The host mints the PIN (SPAKE2); the client enters it. The UI displays a short-lived PIN
//! rather than accepting one.
//!
//! [`NativePairing::add`] pins the fingerprint first, then clears the knock;
//! [`NativePairing::wait_for_decision`] injects an `is_paired` closure into the store-blind
//! approval queue.
//!
//! [`NativePairing::is_paired`] is listing, expiry-blind. [`NativePairing::effective`] is
//! authorization right now (`None` if unpaired or expired). Admission and enforcement use
//! only `effective`. Access mutations publish [`AccessState`] on a per-fingerprint watch;
//! sessions [`NativePairing::subscribe`] at admission. Evidence: the tests below.

use anyhow::Result;
use punktfunk_core::quic::GRANT_ALL;
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

mod approval;
mod arming;
mod sanitize;
mod store;

pub use approval::{classify_source, KnockSource, PairingDecision, PendingRequest, Relay, Via};
pub use arming::PinAttempt;
pub use store::{stored_grants, Access, Device, PairedClient, GRANTS_REV};

/// Counts one live session while held. Last-out for a "this session" record
/// starts [`RECONNECT_GRACE`]; a later last-out invalidates that waiter so the
/// window is always from the latest drop. Drop, not a pair of calls: return,
/// error, or cancel all release the count.
///
/// Named apart from `gamelease::SessionGuard` and `session_status::LiveSessionGuard`, which
/// count different things in the same binary.
pub struct SessionCountGuard {
    np: std::sync::Arc<NativePairing>,
    fp_hex: String,
}

impl Drop for SessionCountGuard {
    fn drop(&mut self) {
        let Some(last_out) = self.np.session_ended(&self.fp_hex) else {
            return;
        };
        // Last one out. Drop cannot await; the runtime this session ran on waits
        // the grace. No runtime (shutdown): the record stays until the next last-out.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (np, fp_hex) = (self.np.clone(), self.fp_hex.clone());
        handle.spawn(async move { np.drop_session_only_after_grace(&fp_hex, last_out).await });
    }
}

/// Result of a delegated approve. Not a `Result`: a refusal here is an answer about the
/// knock, not a failure of the call.
pub enum ApproveOutcome {
    /// Paired. Carries the stored record as it now stands, which a re-pair may have kept.
    Paired(Box<PairedClient>),
    /// No pending request with that id — expired, denied, or already admitted.
    NotFound,
    /// The knock came from the internet, through a page server (`relayed`) or from a public page
    /// this host does not know (`unfamiliar_origin`), where the operator cannot tell whose it is.
    /// Admit it by arming a PIN bound to its fingerprint instead.
    WanNeedsBoundPin {
        relayed: bool,
        unfamiliar_origin: bool,
    },
}

impl ApproveOutcome {
    /// The stored record, or `None` for either refusal.
    #[cfg(test)]
    pub fn paired(self) -> Option<PairedClient> {
        match self {
            ApproveOutcome::Paired(c) => Some(*c),
            ApproveOutcome::NotFound | ApproveOutcome::WanNeedsBoundPin { .. } => None,
        }
    }
}

/// What a live session observes about its device's access. Carries the record's raw deadline
/// rather than a pre-evaluated verdict — expiry is checked against the wall clock each time,
/// so "expire now" is a deadline in the past and the session's own deadline task fires on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessState {
    /// Masked grant bits. `0` when revoked.
    pub grants: u32,
    /// Unix seconds, host wall clock. `None` = permanent.
    pub deadline_unix: Option<i64>,
    /// Fingerprint is gone from the store. End sessions; do not mute them. Distinct from
    /// view-only (`grants == 0`, `revoked == false`), where the session stays as a spectator.
    pub revoked: bool,
}

impl AccessState {
    /// Whether a live session under this state has run out at `now_unix`: its record is gone, or
    /// its deadline's second has come. That second is expired, as `effective` reads it.
    pub fn run_out(&self, now_unix: i64) -> bool {
        self.revoked || self.deadline_unix.is_some_and(|d| now_unix >= d)
    }
}

/// A name the operator types, cleaned like a device's own.
pub(crate) use sanitize::clean_name;
/// Shared by the stream marker's quoting and the plugin-text sanitizers.
pub(crate) use sanitize::is_spoofy_char;
/// Stable path for the native accept loop.
pub(crate) use sanitize::sanitize_device_name;

/// How long a "this session" record outlives its last session. A router blip, a client
/// restart or a sleeping laptop must not cost the guest a re-pair; anything longer starts to
/// look like the deadline this grant exists to replace. Deliberately not `gamelease`'s
/// disconnect grace: that one keeps a *game* running, this one keeps *trust*.
#[cfg(not(test))]
pub const RECONNECT_GRACE: Duration = Duration::from_secs(60);
/// The tests exercise the ordering — last session out, reconnect inside the window, nothing
/// coming back — not the length of the wait.
#[cfg(test)]
pub const RECONNECT_GRACE: Duration = Duration::from_millis(60);

pub struct NativePairing {
    arm: arming::ArmState,
    store: store::TrustStore,
    approval: approval::ApprovalQueue,
    /// Fingerprint (lowercased) → live-session channel. Senders stay after unpair so a
    /// late subscriber cannot race a close; a re-pair publishes on the same channel.
    access_watch: Mutex<HashMap<String, watch::Sender<AccessState>>>,
    /// Woken by each [`Self::subscribe`], so a seat host's box watch republishes at once.
    subscribe_wake: tokio::sync::Notify,
    /// Live session counts plus last-out generation, keyed by lowercased fingerprint.
    /// Every admitted session counts; only a "this session" record reads the total.
    live: Mutex<Live>,
    /// "This session" guests the startup sweep kept because they may play on a seat, and whether
    /// a seat was seen to list them. [`Self::take_kept_at_start`] hands them out once.
    kept_at_start: Mutex<Vec<(String, bool)>>,
    /// [`REFUSE_P256`], which a test may turn off.
    refuse_p256: std::sync::atomic::AtomicBool,
    /// The devices [`Self::note_refused`] has told of, by their records' names.
    refused_seen: Mutex<std::collections::HashSet<String>>,
}

/// This host refuses every P-256 device credential: a client certificate, a browser's device
/// key. An app that offers one is told to update, and a browser to pair again. A device pairs by
/// PIN and knocks with its ML-DSA-87 certificate, which then names its record. The host still
/// answers a P-256 handshake, for the one close that says so. A record made before the refusal
/// keeps the P-256 certificate's name, and its device proves the ML-DSA-87 pin the record holds.
///
/// The code that moves an app off P-256 over a session it proved with that key, from
/// `hold_offered_pin` to the `Rollover` frame, runs only where this is off.
const REFUSE_P256: bool = true;

/// Session counts and last-out generations behind one lock so a reconnect cannot
/// land between "still live?" and "remove the record".
struct Live {
    counts: HashMap<String, u32>,
    /// Bumped when a fingerprint's count hits zero, with the moment that was. A grace waiter
    /// drops the record only if this still matches the generation it started with.
    last_out: HashMap<String, (u64, tokio::time::Instant)>,
}

pub struct NativePairingStatus {
    pub armed: bool,
    pub pin: Option<String>,
    /// Seconds left. `None` = no expiry (the `punktfunk1-host` start-up arm).
    pub expires_in_secs: Option<u64>,
    pub paired_clients: u32,
}

impl NativePairing {
    /// Load the trust store. `store_path = None` uses the default path. `arm_at_start` (the
    /// standalone `punktfunk1-host` CLI) arms immediately with `fixed_pin` or a random PIN and
    /// no expiry.
    pub fn load_with(
        store_path: Option<PathBuf>,
        fixed_pin: Option<String>,
        arm_at_start: bool,
    ) -> Result<NativePairing> {
        let store = store::TrustStore::open(store_path)?;
        let np = NativePairing::with_store(store, fixed_pin, arm_at_start);
        // A seat host's read-only store never sweeps, and a host with no seats has no guest on
        // one. The door, and a Windows host with seats on, ask each guest's seat for 10 s at most.
        if !np.store.read_only() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            np.drop_session_only_records(crate::seats::sent::on_seat_at_start(deadline));
            crate::seats::sent::save();
        }
        Ok(np)
    }

    fn with_store(
        store: store::TrustStore,
        fixed_pin: Option<String>,
        arm_at_start: bool,
    ) -> NativePairing {
        let refused = pf_paths::seat::pairing_refused() || store.read_only();
        NativePairing {
            arm: arming::ArmState::new(arm_at_start && !refused, fixed_pin),
            store,
            approval: approval::ApprovalQueue::new(),
            access_watch: Mutex::new(HashMap::new()),
            subscribe_wake: tokio::sync::Notify::new(),
            live: Mutex::new(Live {
                counts: HashMap::new(),
                last_out: HashMap::new(),
            }),
            kept_at_start: Mutex::new(Vec::new()),
            refuse_p256: std::sync::atomic::AtomicBool::new(REFUSE_P256),
            refused_seen: Mutex::default(),
        }
    }

    /// Whether this host refuses a device credential of `alg` ([`REFUSE_P256`]). `None`, no
    /// credential or one of no known type, is not refused here.
    pub fn refuses(&self, alg: Option<crate::https::KeyAlgorithm>) -> bool {
        alg == Some(crate::https::KeyAlgorithm::P256)
            && self.refuse_p256.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether this host refuses a device's client certificate whose key is `alg`: with
    /// [`REFUSE_P256`] on, every key but ML-DSA-87, `None` (a type of no device key) included.
    /// The caller asks only when a certificate was presented.
    pub fn refuses_cert(&self, alg: Option<crate::https::KeyAlgorithm>) -> bool {
        alg != Some(crate::https::KeyAlgorithm::MlDsa87)
            && self.refuse_p256.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Admit P-256 credentials or refuse them, in place of [`REFUSE_P256`].
    #[cfg(test)]
    pub fn admit_p256(&self, admit: bool) {
        self.refuse_p256
            .store(!admit, std::sync::atomic::Ordering::Relaxed);
    }

    /// The device that proved the credential `hex` was refused for its key ([`REFUSE_P256`]).
    /// `false` for one this host doesn't list. A listed one is logged by name and raises
    /// `access.refused`, so its owner learns which device needs an update or a new pairing. Once
    /// a device until the host restarts: an old app asks every few seconds.
    pub fn note_refused(&self, hex: &str) -> bool {
        let Some(record) = self.store.get(hex) else {
            return false;
        };
        let key = record.fingerprint.to_ascii_lowercase();
        if !self.refused_seen.lock().unwrap().insert(key) {
            return true;
        }
        tracing::info!(
            device = %record.name,
            fingerprint = %record.fingerprint,
            "a paired device's P-256 key refused — it needs an update, or a new pairing"
        );
        crate::events::emit(crate::events::EventKind::AccessRefused {
            device: crate::events::DeviceRef {
                name: record.name,
                fingerprint: record.fingerprint,
                plane: crate::events::Plane::Native,
            },
        });
        true
    }

    /// A host that is starting has no live sessions of its own, so a "this session" grant has
    /// ended with the restart, an update or a crash. The counter is in memory only, so without
    /// this sweep the record would outlive the guest.
    ///
    /// A guest on a seat outlives the box's host: the seat hosts end a guest whose record is
    /// gone. `on_seat` says whether the device plays there; unless it answers `Some(false)` the
    /// record stays, and [`Self::take_kept_at_start`] names the guest for a hold.
    fn drop_session_only_records(&self, on_seat: impl Fn(&str) -> Option<bool>) {
        if self.store.read_only() {
            return;
        }
        for client in self.store.list() {
            if !client.until_disconnect {
                continue;
            }
            let seen = on_seat(&client.fingerprint);
            if seen != Some(false) {
                tracing::info!(
                    name = %client.name,
                    fingerprint = %client.fingerprint,
                    "kept a this-session grant: its device may still play on a seat"
                );
                self.kept_at_start
                    .lock()
                    .unwrap()
                    .push((client.fingerprint, seen == Some(true)));
                continue;
            }
            match self.store.remove(&client.fingerprint) {
                Ok(true) => tracing::info!(
                    name = %client.name,
                    fingerprint = %client.fingerprint,
                    "dropped a this-session grant left by the previous run"
                ),
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    error = %e,
                    fingerprint = %client.fingerprint,
                    "couldn't drop a this-session grant at startup"
                ),
            }
        }
    }

    /// The guests the startup sweep kept, with whether a seat was seen to list each, once.
    pub fn take_kept_at_start(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut *self.kept_at_start.lock().unwrap())
    }

    /// Arm with a fresh PIN for `ttl`, unbound (any well-formed attempt consumes it) and with
    /// no access choice. Prefer [`Self::arm_for`] on untrusted LANs — an unbound window is
    /// burnable by any peer.
    #[cfg(test)]
    pub fn arm(&self, ttl: Duration) -> String {
        self.arm.arm_for(ttl, None, None)
    }

    /// Arm with a fresh PIN for `ttl`. `bound_fp` restricts consumption to that fingerprint;
    /// another peer can neither pair nor burn the window. `access` is the operator's grant
    /// for whoever completes the ceremony; `None` = full/permanent default.
    pub fn arm_for(
        &self,
        ttl: Duration,
        bound_fp: Option<String>,
        access: Option<Access>,
    ) -> String {
        self.arm.arm_for(ttl, bound_fp, access)
    }

    /// Access choice on the current window (`None` if disarmed, expired, or unset).
    #[cfg(test)]
    pub fn armed_access(&self) -> Option<Access> {
        self.arm.armed_access()
    }

    /// PIN for an attempt from `client_fp_hex` knocking from `source`. A window bound to a
    /// record's name also answers that record's pin. `BoundToOther` and `UnboundForWan` both
    /// mean reject without consuming the window; `Disarmed` means none is armed.
    pub fn pin_for_attempt(&self, client_fp_hex: &str, source: KnockSource) -> PinAttempt {
        if self.pairing_refused() {
            return PinAttempt::Disarmed;
        }
        // A window is bound to the name a knock was filed under, and a device that moved
        // off that name shows its pin.
        match self.arm.pin_for_attempt(client_fp_hex, source) {
            PinAttempt::BoundToOther => match self.paired_as(client_fp_hex) {
                Some(name) => self.arm.pin_for_attempt(&name, source),
                None => PinAttempt::BoundToOther,
            },
            attempt => attempt,
        }
    }

    /// A seat host: devices pair with the box, so no PIN window opens and no knock parks.
    pub fn pairing_refused(&self) -> bool {
        pf_paths::seat::pairing_refused() || self.store.read_only()
    }

    pub fn disarm(&self) {
        self.arm.disarm()
    }

    /// Consume the window `pin` belongs to: its access choice (`Some(None)` is full/permanent),
    /// or `None` when it lapsed or was re-armed, which leaves the live window armed. A PIN is
    /// taken once, however many ceremonies hold it.
    pub fn take_window(&self, pin: &str) -> Option<Option<Access>> {
        self.arm.take(pin)
    }

    /// Current valid PIN, or `None` if disarmed/expired.
    #[cfg(test)]
    pub fn current_pin(&self) -> Option<String> {
        self.arm.current_pin()
    }

    pub fn status(&self) -> NativePairingStatus {
        let (armed, pin, expires_in_secs) = self.arm.snapshot();
        NativePairingStatus {
            armed,
            pin,
            expires_in_secs,
            paired_clients: self.store.count(),
        }
    }

    /// Listed in the paired set, expiry-blind. An expired guest still shows in the device list
    /// and still short-circuits the approval queue. Admission and enforcement use
    /// [`Self::effective`].
    #[cfg(test)]
    pub fn is_paired(&self, fp_hex: &str) -> bool {
        self.store.is_paired(fp_hex)
    }

    /// Grant mask authorized at `now_unix` (host wall clock, unix seconds): `None` if unpaired
    /// or expired. Absent grants mean full control; reserved bits are already masked. Access that
    /// lasts as long as a friend invite outlives the invite's end while its device is in a
    /// session ([`Self::in_session`]). A new session asks [`Self::admits`].
    pub fn effective(&self, fp_hex: &str, now_unix: i64) -> Option<u32> {
        let record = self.store.get(fp_hex)?;
        let expired = record.expires_unix.is_some_and(|t| now_unix >= t);
        let spared = record.invite.is_some()
            && match record.invite_over {
                true => self.plays(&record.fingerprint),
                false => self.in_session(&record.fingerprint),
            };
        (!expired || spared).then(|| stored_grants(&record))
    }

    /// [`Self::effective`] for a device that opens a session. Once its friend invite is over, the
    /// session that is live goes on and no other starts, or each would keep the access for the
    /// next one.
    pub fn admits(&self, fp_hex: &str, now_unix: i64) -> Option<u32> {
        let over = self.store.get(fp_hex)?.invite_over;
        self.effective(fp_hex, now_unix).filter(|_| !over)
    }

    /// Whether `fp_hex` may still play here ([`Self::effective`]), for a game it left running. A
    /// store that can't be read now says nothing.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "Linux keeps games")
    )]
    pub fn still_admits(&self, fp_hex: &str) -> bool {
        self.effective(fp_hex, crate::clock::unix_secs()).is_some() || !self.store.readable()
    }

    /// Whether `fp_hex` holds a live session.
    fn plays(&self, fp_hex: &str) -> bool {
        let live = self.live.lock().unwrap();
        live.counts.contains_key(&fp_hex.to_ascii_lowercase())
    }

    /// Whether `fp_hex` holds a live session, or left its last one less than
    /// [`RECONNECT_GRACE`] ago.
    pub fn in_session(&self, fp_hex: &str) -> bool {
        let live = self.live.lock().unwrap();
        let key = fp_hex.to_ascii_lowercase();
        let left = live.last_out.get(&key);
        live.counts.contains_key(&key) || left.is_some_and(|(_, at)| at.elapsed() < RECONNECT_GRACE)
    }

    /// Whether `fp_hex` may open a session here within `wait`. A seat host's store is a copy of
    /// the box's file, so a device the box paired a moment ago arrives with the next copy.
    pub async fn admits_within(&self, fp_hex: &str, wait: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            if self.admits(fp_hex, crate::clock::unix_secs()).is_some() {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// [`Self::device_name`] on a seat host for an ML-DSA-87 certificate: the name of the
    /// record it names or pins, within `wait`. The box confirms a pin a moment before it sends
    /// the device here, and the pin arrives with the next copy, so a certificate no record
    /// knows yet is asked again until then.
    pub async fn pinned_name_within(
        &self,
        presented: &[u8; 32],
        wait: Duration,
    ) -> Option<[u8; 32]> {
        let deadline = tokio::time::Instant::now() + wait;
        let hex = hex::encode(presented);
        loop {
            let unknown = self.store.device(&hex, None) == Device::Unknown;
            if !unknown || tokio::time::Instant::now() >= deadline {
                return self.device_name(presented, None);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Note on the record named `fp_hex` that its device proved an ML-DSA-87 certificate, when
    /// `conn` was dialed on one. A record named by that certificate holds no pin to tell.
    pub(crate) fn note_mldsa87(&self, conn: &crate::native::link::SessionLink, fp_hex: &str) {
        if conn.on_mldsa87() {
            self.device_hex(fp_hex, Some(crate::https::KeyAlgorithm::MlDsa87));
        }
    }

    /// GameStream grant for this fingerprint. No row means ungoverned full control — that plane's
    /// pairing authority is its cert list, not this store. A row that exists governs as native
    /// (`effective`): mask, reserved bits cleared, expiry → `None`. One snapshot: `is_paired`
    /// then `effective` can race a delete into "listed but expired" for a just-ungoverned row.
    #[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
    pub fn moonlight_effective(&self, fp_hex: &str, now_unix: i64) -> Option<u32> {
        match self.store.get(fp_hex) {
            None => Some(GRANT_ALL),
            Some(c) => {
                if c.expires_unix.is_some_and(|t| now_unix >= t) {
                    None
                } else {
                    Some(stored_grants(&c))
                }
            }
        }
    }

    /// Record a successful pairing with no explicit access choice. New fingerprint: full
    /// permanent default. Existing: name-only — grants and expiry stay, so a limited guest
    /// cannot re-pair itself to full control. Widening goes through [`Self::add_with_access`],
    /// [`Self::set_access`], or [`Self::approve_pending`].
    #[cfg(test)]
    pub fn add(&self, name: &str, fp_hex: &str) -> Result<()> {
        self.add_with_access(name, fp_hex, None)
    }

    /// Record a successful pairing. `Some(access)` replaces the record; `None` preserves as
    /// [`Self::add`]. Persist failure rolls the in-memory store back. Pins first, then clears
    /// the knock and wakes waiters — [`Self::wait_for_decision`] requires a woken waiter to
    /// observe paired and no longer pending — then publishes to live watchers.
    pub fn add_with_access(&self, name: &str, fp_hex: &str, access: Option<Access>) -> Result<()> {
        // A device that moved pairs with its pin: its knock is filed under the record's name.
        let record = self.store.add_with_access(name, fp_hex, access)?;
        self.paired(name, &record, access.is_some());
        Ok(())
    }

    /// Writes the record of a device that came through a friend invite and proved its key, marked
    /// [`PairedClient::invited`]. With `invite`, its access lasts as long as that invite, whose end
    /// is `access.expires_unix`.
    pub fn admit_invited(
        &self,
        name: &str,
        fp_hex: &str,
        access: Access,
        invite: Option<&str>,
    ) -> Result<()> {
        self.store
            .approve(name, fp_hex, Some(access), invite, true)?;
        self.paired(name, fp_hex, true);
        Ok(())
    }

    /// [`Self::admit_invited`] with full access that has no end.
    #[cfg(test)]
    pub(crate) fn admit_a_friend(&self, fp_hex: &str) {
        let access = Access {
            grants: GRANT_ALL,
            expires_unix: None,
            until_disconnect: false,
        };
        self.admit_invited("Friend", fp_hex, access, None).unwrap();
    }

    /// Whether a friend invite let in the device whose record is named `fp_hex`. A record without
    /// [`PairedClient::invited`] tells by the invite its access lasts as long as.
    pub fn by_invite(&self, fp_hex: &str) -> bool {
        self.store
            .get(fp_hex)
            .is_some_and(|c| c.invited || c.invite.is_some())
    }

    /// Makes [`Self::by_invite`] what the second-device rule of a seat goes by
    /// ([`pf_vdisplay::CAME_BY_INVITE`]), for the rest of the process.
    pub fn tell_who_came_by_invite(self: &std::sync::Arc<Self>) {
        let np = std::sync::Arc::clone(self);
        let _ = pf_vdisplay::CAME_BY_INVITE.set(Box::new(move |fp| np.by_invite(fp)));
    }

    /// The friend invite `id` is gone, so the access that lasts as long as it ends: at once, or
    /// with the session its device is in, which it can't come back to. Returns the names of those
    /// records.
    pub fn end_invite_access(&self, id: &str) -> Vec<String> {
        let now = crate::clock::unix_secs();
        self.store.end_invite(id, now).unwrap_or_else(|e| {
            tracing::warn!(error = %format!("{e:#}"), "access of a friend invite not ended");
            Vec::new()
        })
    }

    /// The friend invite `id` ends at `unix`, and is still there.
    #[cfg(test)]
    pub(crate) fn move_invite_end(&self, id: &str, unix: i64) {
        self.store.move_invite_end(id, unix);
    }

    /// The name of the record a pairing with the credential `hex` pairs again
    /// ([`store::TrustStore::add_with_access`]), if any.
    pub fn paired_as(&self, hex: &str) -> Option<String> {
        self.store.paired_as(hex)
    }

    /// What follows a record's write, for a PIN pairing and an approval alike: the knock
    /// cleared and its waiters woken, the events, and the publish to live watchers.
    fn paired(&self, name: &str, fp_hex: &str, chose_access: bool) {
        self.approval.admit_and_clear(fp_hex);
        // Every successful pairing (PIN and delegated approval) passes here, so
        // `pairing.completed` fires once.
        let device = crate::events::DeviceRef {
            name: sanitize_device_name(name, fp_hex),
            fingerprint: fp_hex.to_string(),
            plane: crate::events::Plane::Native,
        };
        crate::events::emit(crate::events::EventKind::PairingCompleted {
            device: device.clone(),
        });
        // `access.granted` only for an explicit operator choice (approve dialog, arm
        // window). Read the stored record: reserved bits are already masked and grant
        // time stamped. A choice-less pairing emits only `pairing.completed` above.
        if chose_access {
            if let Some(stored) = self.store.get(fp_hex) {
                crate::events::emit(crate::events::EventKind::AccessGranted {
                    device,
                    grants: stored_grants(&stored),
                    expires_unix: stored.expires_unix,
                });
            }
        }
        self.publish_current(fp_hex);
    }

    /// Overwrite a paired device's access, persist, then publish to live sessions in one
    /// watch event. Returns `false` (no write, no publish) for an unknown fingerprint —
    /// editing access is not a way to pair.
    pub fn set_access(&self, fp_hex: &str, access: Access) -> Result<bool> {
        if !self.store.set_access(fp_hex, access)? {
            return Ok(false);
        }
        // Read the stored record so hooks see masked bits actually in force.
        if let Some(stored) = self.store.get(fp_hex) {
            crate::events::emit(crate::events::EventKind::AccessChanged {
                grants: stored_grants(&stored),
                device: crate::events::DeviceRef {
                    name: stored.name,
                    fingerprint: fp_hex.to_ascii_lowercase(),
                    plane: crate::events::Plane::Native,
                },
                expires_unix: stored.expires_unix,
            });
        }
        self.publish_current(fp_hex);
        Ok(true)
    }

    /// Subscribe to this fingerprint's access. Current value is the state now (unpaired ⇒
    /// already `revoked`), read from the store first: a seat host's box watch skips its
    /// republish while nobody listens. Later pair/edit/unpair arrive as change notifications,
    /// and the wake moves the box watch to its 1 s cadence ([`Self::subscribed`]).
    pub fn subscribe(&self, fp_hex: &str) -> watch::Receiver<AccessState> {
        self.publish_current(fp_hex);
        let rx = self.access_watch.lock().unwrap()[&fp_hex.to_ascii_lowercase()].subscribe();
        self.subscribe_wake.notify_one();
        rx
    }

    /// Resolves after the next [`Self::subscribe`], or at once if one came since the last wait.
    pub async fn subscribed(&self) {
        self.subscribe_wake.notified().await;
    }

    /// Whether a session or a stream still listens to any fingerprint's access.
    pub fn watched(&self) -> bool {
        let map = self.access_watch.lock().unwrap();
        map.values().any(|tx| tx.receiver_count() > 0)
    }

    fn current_state(&self, fp_hex: &str) -> AccessState {
        match self.store.get(fp_hex) {
            Some(c) => AccessState {
                grants: stored_grants(&c),
                // A friend invite's end cuts no live session, so the session hears of none.
                deadline_unix: c.expires_unix.filter(|_| c.invite.is_none()),
                revoked: false,
            },
            None => AccessState {
                grants: 0,
                deadline_unix: None,
                revoked: true,
            },
        }
    }

    /// Publish `fp_hex` to its watchers. No-op if nobody subscribed and nothing mutated it:
    /// the channel is minted lazily. Same-value mutations wake nobody.
    fn publish_current(&self, fp_hex: &str) {
        let state = self.current_state(fp_hex);
        let mut map = self.access_watch.lock().unwrap();
        let tx = map
            .entry(fp_hex.to_ascii_lowercase())
            .or_insert_with(|| watch::channel(state).0);
        tx.send_if_modified(|cur| {
            if *cur == state {
                false
            } else {
                *cur = state;
                true
            }
        });
    }

    /// Whether the store is the box's file, which another process writes.
    pub fn follows_box(&self) -> bool {
        self.store.read_only()
    }

    /// Publishes every watched fingerprint from the store as it is now. A seat host's store is
    /// the box's file, so its edits arrive here and not through a mutator. A file that is missing
    /// or garbled says nothing, so a glitch in the copy doesn't end every session. With nobody
    /// listening the file is not read.
    pub fn republish_watched(&self) {
        if !self.watched() || !self.store.readable() {
            return;
        }
        let watched: Vec<String> = self.access_watch.lock().unwrap().keys().cloned().collect();
        for fp_hex in watched {
            self.publish_current(&fp_hex);
        }
    }

    pub fn list(&self) -> Vec<PairedClient> {
        self.store.list()
    }

    /// Player slot this device's pads take, 0-based. `None` = the lazy claim. Expiry-blind:
    /// it places controllers, so an expired record's pick is simply not reached.
    pub fn pad_slot_of(&self, fp_hex: &str) -> Option<u8> {
        self.store.get(fp_hex)?.preferred_pad_slot
    }

    /// Remember which player this device is, so its next connect lands on the same slot.
    /// `false` (no write) for an unknown fingerprint.
    pub fn set_pad_slot(&self, fp_hex: &str, slot: Option<u8>) -> Result<bool> {
        self.store.set_pad_slot(fp_hex, slot)
    }

    /// Record that `fp_hex` opened a session now, on `platform` when known: what the Devices
    /// list shows. A seat host reads the box's store, and the box records it. A failed save is
    /// logged; the session goes on.
    pub fn note_session(&self, fp_hex: &str, platform: Option<&str>) {
        if self.store.read_only() {
            return;
        }
        if let Err(e) = self
            .store
            .note_session(fp_hex, crate::clock::unix_secs(), platform)
        {
            tracing::warn!(error = %format!("{e:#}"), "paired device's last session not saved");
        }
    }

    /// Hold a live-session count for `fp_hex` until the guard drops. Every admitted
    /// session counts; only a "this session" record reads the total.
    pub fn session_started(self: &std::sync::Arc<Self>, fp_hex: &str) -> SessionCountGuard {
        *self
            .live
            .lock()
            .unwrap()
            .counts
            .entry(fp_hex.to_ascii_lowercase())
            .or_insert(0) += 1;
        SessionCountGuard {
            np: self.clone(),
            fp_hex: fp_hex.to_ascii_lowercase(),
        }
    }

    /// Whether `fp_hex` holds a "this session" record, which ends with its last session.
    pub fn is_session_only(&self, fp_hex: &str) -> bool {
        self.store.get(fp_hex).is_some_and(|c| c.until_disconnect)
    }

    /// Live sessions for `fp_hex` right now.
    #[cfg(test)]
    pub fn live_sessions(&self, fp_hex: &str) -> u32 {
        self.live
            .lock()
            .unwrap()
            .counts
            .get(&fp_hex.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
    }

    /// Drop one live session. `Some(n)` is last-out: the grace waiter must
    /// carry that generation so a later flap owns the window.
    fn session_ended(&self, fp_hex: &str) -> Option<u64> {
        let mut live = self.live.lock().unwrap();
        let key = fp_hex.to_ascii_lowercase();
        let n = live.counts.get_mut(&key)?;
        *n = n.saturating_sub(1);
        if *n > 0 {
            return None;
        }
        live.counts.remove(&key);
        let now = tokio::time::Instant::now();
        let last_out = live.last_out.entry(key).or_insert((0, now));
        *last_out = (last_out.0 + 1, now);
        Some(last_out.0)
    }

    /// Wait [`RECONNECT_GRACE`], then drop a "this session" record if this last-out
    /// is still the latest and the device did not come back. `session_started` and
    /// this waiter share the `live` lock so a reconnect cannot land between the live
    /// check and the remove. The store lock is innermost: `live` and the watch map each take
    /// it, never the reverse.
    async fn drop_session_only_after_grace(&self, fp_hex: &str, last_out: u64) {
        // A seat host reads the box's store; the box drops the record.
        if self.store.read_only() {
            return;
        }
        tokio::time::sleep(RECONNECT_GRACE).await;
        let removed = {
            let live = self.live.lock().unwrap();
            let key = fp_hex.to_ascii_lowercase();
            if live.counts.contains_key(&key) {
                return;
            }
            if live.last_out.get(&key).map(|(n, _)| *n) != Some(last_out) {
                return;
            }
            match self.store.get(fp_hex) {
                Some(record) if record.until_disconnect => {
                    Some((record.name, self.store.remove(fp_hex)))
                }
                _ => return,
            }
        };
        let Some((name, removed)) = removed else {
            return;
        };
        match removed {
            Ok(true) => {
                self.publish_current(fp_hex);
                tracing::info!(
                    %name,
                    fingerprint = %fp_hex,
                    "this-session access ended with the device's last session"
                );
            }
            Ok(false) => {}
            // The record stays and the operator can still unpair by hand; keeping a row too
            // long is the safe direction to fail in, not one to panic over.
            Err(e) => tracing::warn!(
                error = %e,
                fingerprint = %fp_hex,
                "couldn't drop a this-session record"
            ),
        }
    }

    /// Remove by fingerprint. Persist failure rolls the in-memory store back. A removal
    /// publishes `revoked` so live sessions can end themselves.
    pub fn remove(&self, fp_hex: &str) -> Result<bool> {
        let removed = self.store.remove(fp_hex)?;
        if removed {
            self.publish_current(fp_hex);
        }
        Ok(removed)
    }

    /// Remove every paired client in one write. Returns the fingerprints so the caller can
    /// end those sessions. Persist failure removes nothing. Publishes `revoked` per row.
    pub fn remove_all(&self) -> Result<Vec<String>> {
        let removed = self.store.remove_all()?;
        for fp in &removed {
            self.publish_current(fp);
        }
        Ok(removed)
    }

    /// Record an unpaired knock. A re-knock from the same fingerprint refreshes in place
    /// (same id, new generation). The generation is what [`Self::wait_for_decision`] admits.
    /// A knock a page server relayed, or one an unfamiliar public page opened, is strict.
    pub fn note_pending(
        &self,
        name: &str,
        fp_hex: &str,
        src_ip: Option<IpAddr>,
        via: &Via,
        profile: Option<&str>,
    ) -> u32 {
        // Only a new fingerprint emits `pairing.pending`. A parked client's retries
        // must not notify the operator once per attempt.
        let was_pending = self.approval.pending_contains(fp_hex);
        let seq = self
            .approval
            .note_pending(name, fp_hex, src_ip, via, profile);
        if !was_pending {
            crate::events::emit(crate::events::EventKind::PairingPending {
                device: crate::events::DeviceRef {
                    name: sanitize_device_name(name, fp_hex),
                    fingerprint: fp_hex.to_string(),
                    plane: crate::events::Plane::Native,
                },
            });
        }
        seq
    }

    /// Keep the ML-DSA-87 pin a knock offered, for [`Self::approve_pending`] to hold. The caller
    /// holds proof that the device owns `pin`'s key.
    pub fn note_offer(&self, fp_hex: &str, knock_seq: u32, pin: [u8; 32]) {
        self.approval.note_offer(fp_hex, knock_seq, pin);
    }

    pub fn pending(&self) -> Vec<PendingRequest> {
        self.approval.pending()
    }

    /// Drops expired entries first.
    #[cfg(test)]
    pub fn pending_contains(&self, fp_hex: &str) -> bool {
        self.approval.pending_contains(fp_hex)
    }

    /// Approve a pending knock: pair under `name_override` (else the knock's name) and drop
    /// the queue entry. `access` is the dialog choice; `None` keeps existing access or the
    /// full/permanent default. `NotFound` = unknown or expired id. Reads the entry (does not
    /// pre-remove), then writes the record and clears the knock — waiters rely on that order.
    /// A record that moved to a pin keeps it. The pin the knock offered is held as the next one,
    /// so a device that left before the approval is known by both its certificates.
    pub fn approve_pending(
        &self,
        id: u32,
        name_override: Option<&str>,
        access: Option<Access>,
    ) -> Result<ApproveOutcome> {
        // The pending card shows a name the device chose for itself, so from the internet or
        // through a page server a one-click approve is a guess about who knocked. Only a PIN window bound to this
        // fingerprint can admit one. Read before the entry, not after: an entry that expires
        // between the two lookups must read as gone, never as a knock with no source.
        let via = match self.approval.source_of(id) {
            None => return Ok(ApproveOutcome::NotFound),
            Some((KnockSource::Wan, via)) => {
                return Ok(ApproveOutcome::WanNeedsBoundPin {
                    relayed: via.relay.is_relayed(),
                    unfamiliar_origin: via.unfamiliar_origin,
                })
            }
            Some((KnockSource::Lan, via)) => via,
        };
        let (knock_name, fp_hex, offered) = match self.approval.read_entry(id) {
            Some(x) => x,
            None => return Ok(ApproveOutcome::NotFound),
        };
        let name = name_override.unwrap_or(&knock_name).to_string();
        // The knock names a record, not the credential shown: a moved device keeps its pin.
        self.store.approve(&name, &fp_hex, access, None, false)?;
        if let (Some(pin), Some(device)) = (offered, punktfunk_core::fp::parse_hex32(&fp_hex)) {
            self.hold_pin(&device, &pin);
        }
        self.paired(&name, &fp_hex, access.is_some());
        if let Some(origin) = &via.origin {
            self.remember_origin(&fp_hex, origin);
        }

        // Read the stored record: `access == None` on a re-pair kept prior grants/expiry.
        Ok(match self.store.get(&fp_hex) {
            Some(c) => ApproveOutcome::Paired(Box::new(c)),
            None => ApproveOutcome::NotFound,
        })
    }

    /// Keep the page `fp_hex` came from on its record, unless the record names one already or
    /// the page is not one to keep ([`Via::of_record`]). A page on a record is familiar
    /// ([`Self::knows_origin`]). A failed save is logged: the pairing stands, and the next
    /// session tries again.
    pub fn remember_origin(&self, fp_hex: &str, origin: &str) {
        if !Via::of_record(origin) {
            return;
        }
        if let Err(e) = self.store.remember_origin(fp_hex, origin) {
            tracing::warn!(error = %format!("{e:#}"), "paired device's page not saved");
        }
    }

    /// The key a device that proved `presented_hex` goes by: its record's name, whether it
    /// showed that credential or the record's pin. The presented one for an unknown device.
    /// `None` for a credential a record moved off. `alg` notes a browser key's algorithm.
    pub fn device_hex(
        &self,
        presented_hex: &str,
        alg: Option<crate::https::KeyAlgorithm>,
    ) -> Option<String> {
        match self.store.device(presented_hex, alg.map(|a| a.id())) {
            Device::Known(name) => Some(name),
            Device::Retired => None,
            Device::Unknown => Some(presented_hex.to_string()),
        }
    }

    /// [`Self::device_hex`] for a certificate's fingerprint.
    pub fn device_name(
        &self,
        presented: &[u8; 32],
        alg: Option<crate::https::KeyAlgorithm>,
    ) -> Option<[u8; 32]> {
        let name = self.device_hex(&hex::encode(presented), alg)?;
        punktfunk_core::fp::parse_hex32(&name).or(Some(*presented))
    }

    /// Hold `pin` as the next pin of the device that just proved `proven`
    /// ([`store::TrustStore::hold_pin`]). The caller holds proof that the device owns `pin`'s
    /// key. A failed save is logged and reads `false`: the device offers again on its next dial.
    pub fn hold_pin(&self, proven: &[u8; 32], pin: &[u8; 32]) -> bool {
        self.store
            .hold_pin(&hex::encode(proven), &hex::encode(pin))
            .unwrap_or_else(|e| {
                tracing::warn!(error = %format!("{e:#}"), "device pin not held");
                false
            })
    }

    /// Whether the record named `name` already moved to `pin`: its certificate proves nothing
    /// now, and a device that offers `pin` holds the credential that does.
    pub fn pinned_to(&self, name: &[u8; 32], pin: &[u8; 32]) -> bool {
        let pin = hex::encode(pin);
        let moved = |c: PairedClient| c.pin.is_some_and(|p| p.eq_ignore_ascii_case(&pin));
        self.store.get(&hex::encode(name)).is_some_and(moved)
    }

    /// Whether a record is named `fp_hex`, expired or not.
    pub fn listed(&self, fp_hex: &str) -> bool {
        self.store.get(fp_hex).is_some()
    }

    /// A paired device came from this page, so its knocks are not strict for the page alone.
    pub fn knows_origin(&self, origin: &str) -> bool {
        self.store
            .list()
            .iter()
            .any(|c| c.origin.as_deref() == Some(origin))
    }

    /// Deny is "not now": the next knock creates a new entry.
    pub fn deny_pending(&self, id: u32) -> bool {
        // Identity for the lifecycle event; deny after this would lose the name.
        let entry = self.approval.read_entry(id);
        let denied = self.approval.deny_pending(id);
        if denied {
            if let Some((name, fp_hex, _)) = entry {
                crate::events::emit(crate::events::EventKind::PairingDenied {
                    device: crate::events::DeviceRef {
                        name: sanitize_device_name(&name, &fp_hex),
                        fingerprint: fp_hex,
                        plane: crate::events::Plane::Native,
                    },
                });
            }
        }
        denied
    }

    /// Park until an operator decides on `fp_hex`, up to `timeout`. `knock_seq` is the
    /// generation [`Self::note_pending`] returned for this connection. The queue is store-blind;
    /// the paired-check closure resolves [`PairingDecision::Approved`] the instant the
    /// fingerprint is authorized. See [`approval::ApprovalQueue::wait_for_decision`].
    ///
    /// The closure uses [`Self::admits`], not [`Self::is_paired`]: an expired guest is still
    /// listed, and resolving on listing would admit the knock before re-grant, then fail
    /// admission with a typed expiry close. A bare PIN re-pair preserves expired access and
    /// does not admit a parked knock either.
    pub async fn wait_for_decision(
        &self,
        fp_hex: &str,
        knock_seq: u32,
        timeout: Duration,
    ) -> PairingDecision {
        self.approval
            .wait_for_decision(fp_hex, knock_seq, timeout, |fp| {
                self.admits(fp, crate::clock::unix_secs()).is_some()
            })
            .await
    }

    /// Test-only park flag. Behavior tests assert a parked knock survives a flood.
    #[cfg(test)]
    fn set_parked(&self, fp_hex: &str, knock_seq: u32, parked: bool) {
        self.approval.set_parked(fp_hex, knock_seq, parked)
    }
}

#[cfg(test)]
mod tests {
    /// Knocks in these tests come from the couch unless a test says otherwise. `None`
    /// classifies as WAN, which refuses a bare approve — that is the point of the rule.
    const LAN_KNOCK: std::net::IpAddr =
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 44));

    use super::approval::{MAX_PENDING_PER_IP, PENDING_CAP};
    use super::*;

    /// The dir is returned with the path: dropping it deletes the store.
    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("paired.json");
        (dir, path)
    }

    /// A device certificate passes only on ML-DSA-87. The browser floor
    /// ([`NativePairing::refuses`]) lets P-384 through too.
    #[test]
    fn a_device_certificate_passes_only_on_ml_dsa_87() {
        use crate::https::KeyAlgorithm::{MlDsa87, P256, P384};
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        let keys = [Some(P256), Some(P384), Some(MlDsa87), None];
        let refused: Vec<bool> = keys.iter().map(|&k| np.refuses_cert(k)).collect();
        assert_eq!(refused, [true, true, false, true]);
        assert!(np.refuses(Some(P256)) && !np.refuses(Some(P384)));
        np.admit_p256(true);
        assert!(keys.iter().all(|&k| !np.refuses_cert(k)));
    }

    #[test]
    fn arm_expire_and_pair() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        assert!(np.current_pin().is_none());
        assert!(!np.status().armed);

        let pin = np.arm(Duration::from_millis(40));
        assert_eq!(pin.len(), 4);
        assert_eq!(np.current_pin().as_deref(), Some(pin.as_str()));
        assert!(np.status().armed);
        std::thread::sleep(Duration::from_millis(60));
        assert!(np.current_pin().is_none(), "window should have expired");
        assert!(!np.status().armed);

        assert!(!np.is_paired("ab12"));
        np.add("Living Room", "AB12").unwrap();
        assert!(
            np.is_paired("ab12"),
            "fingerprint match is case-insensitive"
        );
        assert_eq!(np.list().len(), 1);
        assert_eq!(np.status().paired_clients, 1);
        assert!(np.remove("ab12").unwrap());
        assert!(!np.remove("ab12").unwrap());
        assert!(np.list().is_empty());
    }

    #[test]
    fn pending_knock_approve_and_deny() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        assert!(np.pending().is_empty());

        np.note_pending("device aa11", "AA11", Some(LAN_KNOCK), &Via::DIRECT, None);
        np.note_pending("Bedroom TV", "aa11", Some(LAN_KNOCK), &Via::DIRECT, None);
        let pend = np.pending();
        assert_eq!(pend.len(), 1, "re-knock dedups by fingerprint");
        assert_eq!(pend[0].name, "Bedroom TV");
        let id = pend[0].id;

        assert!(np.deny_pending(id));
        assert!(!np.deny_pending(id));
        assert!(np.pending().is_empty());
        assert!(!np.is_paired("aa11"));

        np.note_pending("device bb22", "BB22", Some(LAN_KNOCK), &Via::DIRECT, None);
        let id = np.pending()[0].id;
        assert!(
            np.approve_pending(9999, None, None)
                .unwrap()
                .paired()
                .is_none(),
            "unknown id"
        );
        let client = np
            .approve_pending(id, Some("Living Room"), None)
            .unwrap()
            .paired()
            .unwrap();
        assert_eq!(client.name, "Living Room");
        assert!(np.is_paired("bb22"), "approval pins the fingerprint");
        assert!(np.pending().is_empty());
        assert_eq!(np.list()[0].name, "Living Room");

        // Distinct source IPs so the per-IP cap does not fire; the global cap holds
        // at PENDING_CAP and evicts the oldest non-parked entries first.
        for i in 0..(PENDING_CAP + 3) {
            let ip = IpAddr::from([10, 0, (i / 256) as u8, (i % 256) as u8]);
            np.note_pending("flood", &format!("f{i:03}"), Some(ip), &Via::DIRECT, None);
        }
        let pend = np.pending();
        assert_eq!(pend.len(), PENDING_CAP);
        assert_eq!(pend[0].fingerprint, "f003", "oldest entries evicted first");
    }

    #[test]
    fn pairing_clears_a_pending_knock() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        np.note_pending("Knocker", "cc44", Some(LAN_KNOCK), &Via::DIRECT, None);
        assert_eq!(np.pending().len(), 1);
        np.add("Knocker", "CC44").unwrap();
        assert!(
            np.pending().is_empty(),
            "a now-paired device must leave the approval list"
        );
        assert!(np.is_paired("cc44"));
    }

    #[test]
    fn add_replaces_case_insensitively() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        np.add("First", "AB12").unwrap();
        np.add("Second", "ab12").unwrap();
        assert_eq!(np.list().len(), 1, "re-add must replace, not duplicate");
        assert_eq!(np.list()[0].name, "Second");
    }

    #[test]
    fn a_session_stamps_the_record_it_opened_on() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        np.add("Deck", "AB12").unwrap();
        assert_eq!(np.list()[0].last_seen_unix, None);
        let before = crate::clock::unix_secs();
        np.note_session("ab12", Some("linux"));
        np.note_session("ffff", Some("linux"));
        let seen = np.list()[0].last_seen_unix.expect("stamped");
        assert!(seen >= before, "{seen} < {before}");
        assert_eq!(np.list().len(), 1, "an unknown device gets no record");
        // A client that does not say keeps the platform an earlier session stated.
        np.note_session("ab12", None);
        assert_eq!(np.list()[0].platform.as_deref(), Some("linux"));
        // It is persisted, not only held in memory.
        let reread = NativePairing::load_with(Some(p), None, false).unwrap();
        assert!(reread.list()[0].last_seen_unix >= Some(seen));
        assert_eq!(reread.list()[0].platform.as_deref(), Some("linux"));
    }

    #[test]
    fn cli_flag_arms_with_no_expiry() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), Some("1234".into()), true).unwrap();
        assert_eq!(np.current_pin().as_deref(), Some("1234"));
        let s = np.status();
        assert!(s.armed);
        assert_eq!(s.expires_in_secs, None, "CLI arming has no expiry");
        np.disarm();
        assert!(np.current_pin().is_none());
    }

    #[tokio::test]
    async fn wait_for_decision_approve_deny_timeout() {
        use std::sync::Arc;
        let (_temp, p) = temp();
        let np = Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());

        let seq = np.note_pending("Knocker", "ab01", Some(LAN_KNOCK), &Via::DIRECT, None);
        let d = np
            .wait_for_decision("ab01", seq, Duration::from_millis(80))
            .await;
        assert_eq!(d, PairingDecision::TimedOut);
        assert!(np.pending_contains("ab01"));

        let ready = np.approval.waiter_ready_generation();
        let np2 = np.clone();
        let waiter = tokio::spawn(async move {
            np2.wait_for_decision("ab01", seq, Duration::from_secs(5))
                .await
        });
        np.approval.wait_for_waiter_ready(ready).await;
        let id = np
            .pending()
            .into_iter()
            .find(|x| x.fingerprint == "ab01")
            .unwrap()
            .id;
        np.approve_pending(id, Some("Approved"), None)
            .unwrap()
            .paired()
            .unwrap();
        assert_eq!(waiter.await.unwrap(), PairingDecision::Approved);
        assert!(np.is_paired("ab01"));

        let seq = np.note_pending("Knock2", "cd02", Some(LAN_KNOCK), &Via::DIRECT, None);
        let ready = np.approval.waiter_ready_generation();
        let np3 = np.clone();
        let waiter = tokio::spawn(async move {
            np3.wait_for_decision("cd02", seq, Duration::from_secs(5))
                .await
        });
        np.approval.wait_for_waiter_ready(ready).await;
        let id = np
            .pending()
            .into_iter()
            .find(|x| x.fingerprint == "cd02")
            .unwrap()
            .id;
        assert!(np.deny_pending(id));
        assert_eq!(waiter.await.unwrap(), PairingDecision::Denied);
        assert!(!np.is_paired("cd02"));

        // Already paired (PIN-ceremony race): generation 0 matches a coincidental waiter
        // and resolves Approved immediately.
        let d = np
            .wait_for_decision("ab01", 0, Duration::from_secs(5))
            .await;
        assert_eq!(d, PairingDecision::Approved);
    }

    /// An expired record is still listed. A paired-check on listing would admit the knock
    /// before re-grant; the session would then die on admission's effective-check. Only
    /// operator re-approval (which refreshes access) may resolve the waiter.
    #[tokio::test]
    async fn expired_record_parks_until_regrant() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        use std::sync::Arc;
        let (_temp, p) = temp();
        let np = Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());
        np.add_with_access(
            "Old Guest",
            "aa77",
            Some(Access {
                grants: GRANT_ALL,
                expires_unix: Some(wall_now() - 10),
                until_disconnect: false,
            }),
        )
        .unwrap();
        assert!(np.is_paired("aa77"), "expired but still listed");

        let seq = np.note_pending("Old Guest", "aa77", Some(LAN_KNOCK), &Via::DIRECT, None);
        let d = np
            .wait_for_decision("aa77", seq, Duration::from_millis(120))
            .await;
        assert_eq!(d, PairingDecision::TimedOut);

        let seq = np.note_pending("Old Guest", "aa77", Some(LAN_KNOCK), &Via::DIRECT, None);
        let ready = np.approval.waiter_ready_generation();
        let np2 = np.clone();
        let waiter = tokio::spawn(async move {
            np2.wait_for_decision("aa77", seq, Duration::from_secs(5))
                .await
        });
        np.approval.wait_for_waiter_ready(ready).await;
        let id = np
            .pending()
            .into_iter()
            .find(|x| x.fingerprint == "aa77")
            .unwrap()
            .id;
        np.approve_pending(
            id,
            None,
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(wall_now() + 3600),
                until_disconnect: false,
            }),
        )
        .unwrap()
        .paired()
        .unwrap();
        assert_eq!(waiter.await.unwrap(), PairingDecision::Approved);
        assert_eq!(np.effective("aa77", wall_now()), Some(GRANT_GAMEPAD));
    }

    /// One Approve admits exactly one session. A re-knock supersedes the previous parked
    /// waiter immediately. A stale-generation waiter that polls only after approval still
    /// resolves `Superseded` off the admitted marker.
    #[tokio::test]
    async fn newest_knock_supersedes_parked_waiter() {
        use std::sync::Arc;
        let (_temp, p) = temp();
        let np = Arc::new(NativePairing::load_with(Some(p.clone()), None, false).unwrap());

        let seq1 = np.note_pending("iPad Pro", "ee01", Some(LAN_KNOCK), &Via::DIRECT, None);
        let ready = np.approval.waiter_ready_generation();
        let np1 = np.clone();
        let waiter1 = tokio::spawn(async move {
            np1.wait_for_decision("ee01", seq1, Duration::from_secs(5))
                .await
        });
        np.approval.wait_for_waiter_ready(ready).await;

        let seq2 = np.note_pending("iPad Pro", "ee01", Some(LAN_KNOCK), &Via::DIRECT, None);
        assert_ne!(seq1, seq2);
        assert_eq!(waiter1.await.unwrap(), PairingDecision::Superseded);
        assert_eq!(np.pending().len(), 1);

        let ready = np.approval.waiter_ready_generation();
        let np2 = np.clone();
        let waiter2 = tokio::spawn(async move {
            np2.wait_for_decision("ee01", seq2, Duration::from_secs(5))
                .await
        });
        np.approval.wait_for_waiter_ready(ready).await;
        let id = np
            .pending()
            .into_iter()
            .find(|x| x.fingerprint == "ee01")
            .unwrap()
            .id;
        np.approve_pending(id, None, None)
            .unwrap()
            .paired()
            .unwrap();
        assert_eq!(waiter2.await.unwrap(), PairingDecision::Approved);

        // After approval the entry is gone and the fingerprint is paired; the admitted
        // marker must still resolve this stale generation as Superseded, not Approved.
        let d = np
            .wait_for_decision("ee01", seq1, Duration::from_millis(80))
            .await;
        assert_eq!(d, PairingDecision::Superseded);
    }

    /// A "this session" record goes when the device's last session ends — but not while another
    /// is live, and not if the device comes back inside the grace. Real clock against the short
    /// test grace: `tokio`'s `test-util` is not enabled here, so there is none to pause. The
    /// reconnect leg takes its guard at once rather than sleeping into the window, which would
    /// race the timer on a loaded runner.
    #[test]
    fn this_session_access_ends_with_the_last_session() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (_temp, path) = temp();
            let np =
                std::sync::Arc::new(NativePairing::load_with(Some(path), None, false).unwrap());
            np.add_with_access(
                "Friend's Deck",
                "dd11",
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: true,
                }),
            )
            .unwrap();

            // Two overlapping sessions: the first ending is not the last one out.
            let first = np.session_started("dd11");
            let second = np.session_started("dd11");
            assert_eq!(np.live_sessions("dd11"), 2);
            drop(first);
            assert_eq!(np.live_sessions("dd11"), 1);
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(
                np.is_paired("dd11"),
                "another live session holds the record"
            );

            // Last one out, then a reconnect inside the grace — taken at once, so no amount of
            // scheduler stall can put it on the wrong side of the timer.
            drop(second);
            let reconnect = np.session_started("dd11");
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(
                np.is_paired("dd11"),
                "a device back inside the grace keeps its access"
            );

            // Nothing comes back this time.
            drop(reconnect);
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(
                !np.is_paired("dd11"),
                "the record goes with the last session"
            );
            assert_eq!(np.effective("dd11", wall_now()), None);
        });
    }

    /// A this-session guest who reconnects and drops again gets a full grace from
    /// the latest drop. The first last-out's timer must not revoke them at the
    /// original deadline — a Wi-Fi flap that recovers then dies again.
    #[test]
    fn this_session_grace_restarts_from_the_latest_drop() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (_temp, path) = temp();
            let np =
                std::sync::Arc::new(NativePairing::load_with(Some(path), None, false).unwrap());
            np.add_with_access(
                "Friend's Deck",
                "aa33",
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: true,
                }),
            )
            .unwrap();

            let first = np.session_started("aa33");
            drop(first);
            // Hold the reconnect across a slice of the first window so that window's
            // waiter is in flight when this drop starts a second one.
            let reconnect = np.session_started("aa33");
            tokio::time::sleep(RECONNECT_GRACE / 2).await;
            drop(reconnect);
            // First waiter is due; second still has a slice of grace left.
            tokio::time::sleep(RECONNECT_GRACE * 3 / 4).await;
            assert!(
                np.is_paired("aa33"),
                "grace is measured from the latest drop, not the first last-out"
            );
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(
                !np.is_paired("aa33"),
                "the record goes once the latest window closes"
            );
        });
    }

    /// The flag is what does it: an ordinary grant outlives its sessions, and a PATCH that only
    /// moves the expiry must not turn a this-session grant permanent.
    #[test]
    fn a_dated_grant_outlives_its_sessions() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (_temp, path) = temp();
            let np =
                std::sync::Arc::new(NativePairing::load_with(Some(path), None, false).unwrap());
            np.add_with_access(
                "Living Room",
                "ee22",
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: Some(wall_now() + 3600),
                    until_disconnect: false,
                }),
            )
            .unwrap();
            drop(np.session_started("ee22"));
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(np.is_paired("ee22"), "a dated grant is not a session grant");

            // Re-granting as "this session" now behaves like one.
            np.set_access(
                "ee22",
                Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: true,
                },
            )
            .unwrap();
            drop(np.session_started("ee22"));
            tokio::time::sleep(RECONNECT_GRACE * 2).await;
            assert!(!np.is_paired("ee22"));
        });
    }

    /// A device that knocked from the couch and came back from the internet must be reclassified.
    /// The entry refreshes in place for up to the pending TTL, so a stale source would let a bare
    /// approve admit exactly the knock the rule exists to refuse.
    #[test]
    fn a_re_knock_is_classified_by_where_it_knocked_from() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        let wan = std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 5));

        np.note_pending(
            "Roaming Laptop",
            "ab99",
            Some(LAN_KNOCK),
            &Via::DIRECT,
            None,
        );
        assert_eq!(np.pending()[0].source, KnockSource::Lan);
        np.note_pending("Roaming Laptop", "ab99", Some(wan), &Via::DIRECT, None);
        assert_eq!(
            np.pending()[0].source,
            KnockSource::Wan,
            "the entry refreshed in place, so its source must refresh too"
        );
        let id = np.pending()[0].id;
        assert!(matches!(
            np.approve_pending(id, None, None).unwrap(),
            ApproveOutcome::WanNeedsBoundPin { .. }
        ));

        // And back again, so the honest direction is not a one-way door.
        np.note_pending(
            "Roaming Laptop",
            "ab99",
            Some(LAN_KNOCK),
            &Via::DIRECT,
            None,
        );
        assert_eq!(np.pending()[0].source, KnockSource::Lan);
    }

    /// A host that is starting has no sessions, so every "this session" grant already ended —
    /// most often by the restart itself. Without the sweep the record would outlive the guest,
    /// because the live count lives only in memory.
    #[test]
    fn a_restart_drops_this_session_grants() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, path) = temp();
        {
            let np = NativePairing::load_with(Some(path.clone()), None, false).unwrap();
            np.add_with_access(
                "Friend's Deck",
                "dd11",
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: true,
                }),
            )
            .unwrap();
            np.add_with_access(
                "Living Room",
                "ee22",
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: false,
                }),
            )
            .unwrap();
            assert!(np.is_paired("dd11") && np.is_paired("ee22"));
        }

        let restarted = NativePairing::load_with(Some(path), None, false).unwrap();
        assert!(
            !restarted.is_paired("dd11"),
            "the guest's session ended when the host did"
        );
        assert!(
            restarted.is_paired("ee22"),
            "an ordinary grant survives a restart"
        );
    }

    /// A guest on a seat outlives the box's host, and the seat hosts end a guest whose record is
    /// gone. The sweep keeps the record of a device a seat lists, or one no seat could rule out,
    /// and drops the rest.
    #[test]
    fn a_restart_keeps_this_session_grants_of_guests_on_a_seat() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, path) = temp();
        {
            let np = NativePairing::load_with(Some(path.clone()), None, false).unwrap();
            for (name, fp) in [("On seat", "dd11"), ("Unknown", "ee22"), ("Gone", "ff33")] {
                let access = Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: None,
                    until_disconnect: true,
                };
                np.add_with_access(name, fp, Some(access)).unwrap();
            }
        }

        let restarted = NativePairing::with_store(store::TrustStore::at(path, false), None, false);
        restarted.drop_session_only_records(|fp| match fp {
            "dd11" => Some(true),
            "ee22" => None,
            _ => Some(false),
        });
        assert!(restarted.is_paired("dd11"), "a seat lists the guest");
        assert!(
            restarted.is_paired("ee22"),
            "a silent seat may hold the guest"
        );
        assert!(!restarted.is_paired("ff33"), "no seat has the guest");
        let mut kept = restarted.take_kept_at_start();
        kept.sort();
        assert_eq!(
            kept,
            [("dd11".to_string(), true), ("ee22".to_string(), false)]
        );
        assert!(restarted.take_kept_at_start().is_empty(), "handed out once");
    }

    /// The address table the admission rules read. Anything not on a network the operator
    /// already let the peer onto is WAN, and an address we could not read is WAN too.
    /// A page server's header makes a knock strict whatever it names: a LAN peer naming a LAN
    /// address, `unknown` and garbage alike. No header classifies the peer by its own address.
    #[test]
    fn a_relayed_knock_is_strict_whatever_it_names() {
        let wan: IpAddr = "203.0.113.5".parse().unwrap();
        let lan: IpAddr = "10.0.0.9".parse().unwrap();
        let cases = [
            (Some(LAN_KNOCK), Some("10.0.0.9"), KnockSource::Wan),
            (Some(LAN_KNOCK), Some("203.0.113.5"), KnockSource::Wan),
            (Some(LAN_KNOCK), Some("unknown"), KnockSource::Wan),
            (Some(LAN_KNOCK), Some("not an address"), KnockSource::Wan),
            (Some(LAN_KNOCK), Some(""), KnockSource::Wan),
            (Some(LAN_KNOCK), None, KnockSource::Lan),
            (Some(wan), None, KnockSource::Wan),
        ];
        for (peer, header, want) in cases {
            let relay = Relay::from_header(header);
            assert_eq!(relay.is_relayed(), header.is_some(), "{header:?}");
            assert_eq!(
                approval::classify_relayed(peer, relay),
                want,
                "{peer:?} with {header:?}"
            );
        }
        assert_eq!(Relay::from_header(Some(" 10.0.0.9 ")), Relay::For(lan));
        assert_eq!(Relay::from_header(Some("unknown")), Relay::Unnamed);

        // The pending entry carries it, so a bare approve meets the strict rule.
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        np.note_pending(
            "Office browser",
            "ab12",
            Some(LAN_KNOCK),
            &Via {
                relay: Relay::For(lan),
                ..Via::DIRECT
            },
            None,
        );
        let entry = &np.pending()[0];
        assert_eq!((entry.source, entry.relayed), (KnockSource::Wan, true));
        assert!(matches!(
            np.approve_pending(entry.id, None, None).unwrap(),
            ApproveOutcome::WanNeedsBoundPin { relayed: true, .. }
        ));
    }

    /// Approving a knock from a page keeps the page on the new record, which makes it familiar.
    #[test]
    fn approving_a_page_knock_keeps_its_page() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        let desk = Via {
            origin: Some("https://desk.local:8443".into()),
            ..Via::DIRECT
        };
        np.note_pending("Safari on Mac", "ab12", Some(LAN_KNOCK), &desk, None);
        assert!(!np.knows_origin("https://desk.local:8443"));
        let id = np.pending()[0].id;
        assert!(np
            .approve_pending(id, None, None)
            .unwrap()
            .paired()
            .is_some());
        assert!(np.knows_origin("https://desk.local:8443"));
    }

    /// A knock from the internet carries a name it chose for itself, so the one-click approve
    /// cannot admit it. The entry survives the refusal: the operator still has to answer it.
    #[test]
    fn a_wan_knock_is_not_admitted_by_a_bare_approve() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        let wan = std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 5));
        np.note_pending("Friend's Deck", "dd88", Some(wan), &Via::DIRECT, None);
        let id = np.pending()[0].id;
        assert_eq!(np.pending()[0].source, KnockSource::Wan);
        assert!(matches!(
            np.approve_pending(id, None, None).unwrap(),
            ApproveOutcome::WanNeedsBoundPin { .. }
        ));
        assert!(!np.is_paired("dd88"), "a refused approve pairs nothing");
        assert_eq!(np.pending().len(), 1, "the knock is still waiting");

        // The same knock from the couch is admitted.
        np.note_pending("Living Room", "ee99", Some(LAN_KNOCK), &Via::DIRECT, None);
        let lan_id = np
            .pending()
            .iter()
            .find(|x| x.fingerprint == "ee99")
            .unwrap()
            .id;
        assert!(np
            .approve_pending(lan_id, None, None)
            .unwrap()
            .paired()
            .is_some());
        assert!(np.is_paired("ee99"));
    }

    /// An open window is for the device in the operator's hands. It answers the couch, refuses
    /// the internet, and a window named for the WAN device's fingerprint answers it.
    #[test]
    fn an_open_window_does_not_answer_the_internet() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        let pin = np.arm(Duration::from_secs(60));
        assert!(
            matches!(np.pin_for_attempt("aa11", KnockSource::Lan), PinAttempt::Pin(x) if x == pin)
        );
        assert!(matches!(
            np.pin_for_attempt("aa11", KnockSource::Wan),
            PinAttempt::UnboundForWan
        ));
        // Refusing must not have consumed the window — the LAN device it was opened for still pairs.
        assert!(
            matches!(np.pin_for_attempt("aa11", KnockSource::Lan), PinAttempt::Pin(x) if x == pin)
        );

        let bound = np.arm_for(Duration::from_secs(60), Some("AA11".into()), None);
        assert!(
            matches!(np.pin_for_attempt("aa11", KnockSource::Wan), PinAttempt::Pin(x) if x == bound),
            "a window named for this fingerprint answers it wherever it knocked from"
        );
        assert!(matches!(
            np.pin_for_attempt("bb22", KnockSource::Wan),
            PinAttempt::BoundToOther
        ));
    }

    /// A window bound to one fingerprint: another peer can neither pair nor burn it
    /// (rejected without a PIN).
    #[test]
    fn armed_pin_is_fingerprint_bindable() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let pin = np.arm(Duration::from_secs(60));
        assert!(
            matches!(np.pin_for_attempt("aa11", KnockSource::Lan), PinAttempt::Pin(x) if x == pin)
        );
        assert!(matches!(
            np.pin_for_attempt("bb22", KnockSource::Lan),
            PinAttempt::Pin(_)
        ));
        let pin = np.arm_for(Duration::from_secs(60), Some("AA11".into()), None);
        assert!(
            matches!(np.pin_for_attempt("aa11", KnockSource::Lan), PinAttempt::Pin(x) if x == pin)
        );
        assert!(matches!(
            np.pin_for_attempt("bb22", KnockSource::Lan),
            PinAttempt::BoundToOther
        ));
        // A device that moved off the bound name shows its pin, and the window is its own.
        np.add("Browser", "aa11").unwrap();
        let moved = |hex: &str| <[u8; 32] as hex::FromHex>::from_hex(hex.repeat(16)).unwrap();
        np.add("Browser", &hex::encode(moved("cc33"))).unwrap();
        assert!(np.hold_pin(&moved("cc33"), &moved("dd44")));
        let pin = np.arm_for(Duration::from_secs(60), Some("CC33".repeat(16)), None);
        let shown = hex::encode(moved("dd44"));
        assert!(
            matches!(np.pin_for_attempt(&shown, KnockSource::Wan), PinAttempt::Pin(x) if x == pin)
        );
        assert!(matches!(
            np.pin_for_attempt("aa11", KnockSource::Wan),
            PinAttempt::BoundToOther
        ));
        np.disarm();
        assert!(matches!(
            np.pin_for_attempt("aa11", KnockSource::Lan),
            PinAttempt::Disarmed
        ));
    }

    /// One source IP cannot exceed the per-IP cap. A parked genuine knock is never
    /// evicted by a flood, even one that fills the global cap from many IPs.
    #[test]
    fn pending_per_ip_cap_and_parked_protection() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let attacker = IpAddr::from([192, 168, 1, 66]);
        for i in 0..20 {
            np.note_pending(
                "flood",
                &format!("atk{i:03}"),
                Some(attacker),
                &Via::DIRECT,
                None,
            );
        }
        assert_eq!(
            np.pending().len(),
            MAX_PENDING_PER_IP,
            "one IP can't exceed the per-IP cap"
        );
        let legit = IpAddr::from([192, 168, 1, 50]);
        let seq = np.note_pending("Living Room", "legit01", Some(legit), &Via::DIRECT, None);
        np.set_parked("legit01", seq, true);
        for i in 0..(PENDING_CAP * 2) {
            let ip = IpAddr::from([10, 0, (i / 256) as u8, (i % 256) as u8]);
            np.note_pending("flood2", &format!("g{i:04}"), Some(ip), &Via::DIRECT, None);
        }
        assert!(
            np.pending_contains("legit01"),
            "a parked, held-open knock is never evicted by a flood"
        );
        assert!(np.pending().len() <= PENDING_CAP, "global cap still holds");
    }

    /// A public IPv6 peer that rotates through its /64 is still one source. Devices on a
    /// private network keep an address each.
    #[test]
    fn a_public_ipv6_64_is_one_source_for_the_pending_cap() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        for i in 0..(MAX_PENDING_PER_IP as u16 * 3) {
            let ip = IpAddr::from([0x2a02, 0x8070, 1, 2, 0, 0, 0, i + 1]);
            np.note_pending(
                "rotates",
                &format!("rot{i:03}"),
                Some(ip),
                &Via::DIRECT,
                None,
            );
        }
        assert_eq!(np.pending().len(), MAX_PENDING_PER_IP);
        for i in 0..(MAX_PENDING_PER_IP as u16 + 2) {
            let ip = IpAddr::from([0xfd00, 0, 0, 0, 0, 0, 0, i + 1]);
            np.note_pending("home", &format!("lan{i:03}"), Some(ip), &Via::DIRECT, None);
        }
        assert_eq!(np.pending().len(), MAX_PENDING_PER_IP * 2 + 2);
    }

    fn wall_now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    /// A store written before grants existed (name + fingerprint only) decodes as full
    /// control, forever.
    #[test]
    fn pre_grants_store_decodes_as_full_permanent() {
        let (_temp, p) = temp();
        std::fs::write(
            &p,
            br#"{ "clients": [ { "name": "Old Laptop", "fingerprint": "ab12" } ] }"#,
        )
        .unwrap();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let listed = np.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Old Laptop");
        assert_eq!(listed[0].grants, None, "absent stays absent");
        assert_eq!(listed[0].expires_unix, None);
        assert_eq!(listed[0].granted_unix, None);
        assert!(np.is_paired("AB12"));
        assert_eq!(
            np.effective("AB12", wall_now()),
            Some(GRANT_ALL),
            "absent grants = full control"
        );
    }

    /// Re-running the pairing ceremony must never widen access. `add()` is name-only for
    /// an existing fingerprint.
    #[test]
    fn repair_via_add_never_escalates() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let now = wall_now();
        let guest = Access {
            grants: GRANT_GAMEPAD,
            expires_unix: Some(now + 3600),
            until_disconnect: false,
        };
        np.add_with_access("Guest Deck", "aa11", Some(guest))
            .unwrap();
        let before = np.list()[0].clone();
        assert_eq!(before.grants, Some(GRANT_GAMEPAD));
        assert_eq!(before.expires_unix, Some(now + 3600));
        assert!(before.granted_unix.is_some());

        np.add("Guest Deck Again", "AA11").unwrap();
        assert_eq!(np.list().len(), 1, "re-pair must not duplicate");
        let after = np.list()[0].clone();
        assert_eq!(after.name, "Guest Deck Again");
        assert_eq!(after.grants, before.grants, "re-pair must NOT touch grants");
        assert_eq!(
            after.expires_unix, before.expires_unix,
            "re-pair must NOT touch expiry"
        );
        assert_eq!(
            after.granted_unix, before.granted_unix,
            "re-pair must NOT re-stamp the grant time"
        );
        assert_eq!(
            np.effective("aa11", now),
            Some(GRANT_GAMEPAD),
            "still controller-only after the re-pair"
        );

        // Limitation is the persisted record, not memory.
        drop(np);
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        assert_eq!(np.effective("aa11", now), Some(GRANT_GAMEPAD));
    }

    /// The record tells that a friend invite let the device in: after a restart, in the copy a
    /// seat's host reads and once its access was edited, until the operator pairs or approves the
    /// device the ordinary way. A record from before it said so tells by its invite.
    #[test]
    fn a_device_an_invite_let_in_is_known_until_it_is_paired_again() {
        let (_temp, p) = temp();
        let open = || NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let for_a_week = Access {
            grants: GRANT_ALL,
            expires_unix: Some(wall_now() + 7 * 86_400),
            until_disconnect: false,
        };
        let np = open();
        np.add_with_access("TV", "aa11", None).unwrap();
        let unmarked = std::fs::read_to_string(&p).unwrap();
        assert!(!unmarked.contains("invited"), "{unmarked}");
        np.admit_invited("Tom", "bb22", for_a_week, None).unwrap();
        np.admit_invited("Ann", "cc33", for_a_week, Some("i1"))
            .unwrap();
        let with_no_end = Access {
            expires_unix: None,
            ..for_a_week
        };
        assert!(np.set_access("cc33", with_no_end).unwrap());

        let copy = p.with_file_name("copy.json");
        std::fs::copy(&p, &copy).unwrap();
        let copy = store::TrustStore::at(copy, true);
        let np = open();
        for (fp, invited) in [("aa11", false), ("bb22", true), ("CC33", true)] {
            assert_eq!(np.by_invite(fp), invited, "{fp}");
            assert_eq!(copy.get(fp).unwrap().invited, invited, "{fp} in the copy");
        }
        assert!(!np.by_invite("dd44"), "no record");

        np.add_with_access("Tom", "bb22", None).unwrap();
        np.note_pending("Ann", "cc33", Some(LAN_KNOCK), &Via::DIRECT, None);
        let id = np.pending()[0].id;
        np.approve_pending(id, None, None).unwrap();
        assert!(!np.by_invite("bb22") && !np.by_invite("cc33"));

        let older = serde_json::json!({"clients": [
            {"name": "Ann", "fingerprint": "cc33", "invite": "i1"}]});
        std::fs::write(&p, older.to_string()).unwrap();
        assert!(open().by_invite("cc33"));
    }

    #[test]
    fn approve_with_access_pins_the_choice() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let now = wall_now();
        np.note_pending("device bb22", "BB22", Some(LAN_KNOCK), &Via::DIRECT, None);
        let id = np.pending()[0].id;
        let client = np
            .approve_pending(
                id,
                Some("Guest Phone"),
                Some(Access {
                    grants: GRANT_GAMEPAD,
                    expires_unix: Some(now + 4 * 3600),
                    until_disconnect: false,
                }),
            )
            .unwrap()
            .paired()
            .unwrap();
        assert_eq!(client.name, "Guest Phone");
        assert_eq!(client.grants, Some(GRANT_GAMEPAD));
        assert_eq!(client.expires_unix, Some(now + 4 * 3600));
        assert!(client.granted_unix.is_some());
        assert_eq!(np.effective("bb22", now), Some(GRANT_GAMEPAD));
    }

    /// Expiry ends authorization, not listing: `effective()` becomes `None` at the
    /// deadline while `is_paired()`/`list()` keep the row.
    #[test]
    fn expiry_flips_effective_but_keeps_the_row() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let now = wall_now();
        np.add_with_access(
            "Evening Guest",
            "cc33",
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 10),
                until_disconnect: false,
            }),
        )
        .unwrap();
        assert_eq!(np.effective("cc33", now), Some(GRANT_GAMEPAD));
        assert_eq!(
            np.effective("cc33", now + 9),
            Some(GRANT_GAMEPAD),
            "still authorized one second before the deadline"
        );
        assert_eq!(
            np.effective("cc33", now + 10),
            None,
            "the deadline itself expires"
        );
        assert_eq!(np.effective("cc33", now + 3600), None);
        assert!(np.is_paired("cc33"), "expired but still LISTED");
        assert_eq!(np.list().len(), 1, "the row survives for the console");
    }

    /// The box watch idles while nobody listens, and a subscriber wakes it at once.
    #[tokio::test]
    async fn a_subscriber_wakes_the_box_watch() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p), None, false).unwrap();
        np.add("Watched Device", "ab12").unwrap();
        assert!(!np.watched(), "a mutation alone leaves nobody listening");
        let rx = np.subscribe("ab12");
        assert!(np.watched());
        tokio::time::timeout(std::time::Duration::from_secs(1), np.subscribed())
            .await
            .expect("the subscribe is remembered for the next wait");
        drop(rx);
        assert!(!np.watched());
    }

    /// A store that smuggles reserved bits cannot feed them into enforcement:
    /// `effective()` and the watch mask with GRANT_ALL on read.
    #[test]
    fn reserved_bits_are_masked_on_read() {
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        np.add("Future Device", "dd44").unwrap();
        let from_the_future = Access {
            grants: GRANT_ALL | (1 << 30),
            expires_unix: None,
            until_disconnect: false,
        };
        assert!(np.set_access("dd44", from_the_future).unwrap());
        assert_eq!(
            np.effective("dd44", wall_now()),
            Some(GRANT_ALL),
            "reserved bit masked off on read"
        );
        assert_eq!(np.subscribe("dd44").borrow().grants, GRANT_ALL);
        assert!(!np.set_access("nope99", from_the_future).unwrap());
        assert!(!np.is_paired("nope99"));
    }

    /// An edit reaches a live subscriber in one event; unpair publishes `revoked`.
    /// Re-pairing publishes fresh state on the same channel.
    #[tokio::test]
    async fn watch_publishes_on_set_access_and_unpair() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        np.add("Living Room", "ee55").unwrap();
        // Registry keys case-insensitively, like the store.
        let mut rx = np.subscribe("EE55");
        assert_eq!(
            *rx.borrow(),
            AccessState {
                grants: GRANT_ALL,
                deadline_unix: None,
                revoked: false
            },
            "initial value is the state now"
        );

        let now = wall_now();
        np.set_access(
            "ee55",
            Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 60),
                until_disconnect: false,
            },
        )
        .unwrap();
        rx.changed().await.unwrap();
        assert_eq!(
            *rx.borrow(),
            AccessState {
                grants: GRANT_GAMEPAD,
                deadline_unix: Some(now + 60),
                revoked: false
            }
        );

        assert!(np.remove("ee55").unwrap());
        rx.changed().await.unwrap();
        assert_eq!(
            *rx.borrow(),
            AccessState {
                grants: 0,
                deadline_unix: None,
                revoked: true
            }
        );

        // Same channel: a stale-but-alive subscriber sees the new state.
        np.add("Living Room", "ee55").unwrap();
        rx.changed().await.unwrap();
        assert!(!rx.borrow().revoked);
        assert_eq!(rx.borrow().grants, GRANT_ALL);

        assert!(np.subscribe("zz99").borrow().revoked);
    }

    /// A later mtime than the seat's read, whatever the filesystem's clock granularity.
    fn later_mtime(path: &std::path::Path, secs: u64) {
        let later = std::time::SystemTime::now() + Duration::from_secs(secs);
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(later).unwrap();
    }

    /// A device the box pairs while it is already at the seat is admitted once the copy names
    /// it; one the box never paired is not.
    #[tokio::test]
    async fn a_seat_admits_a_device_once_the_boxes_pairing_reaches_it() {
        let (_temp, p) = temp();
        let box_np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let seat = NativePairing::with_store(store::TrustStore::at(p.clone(), true), None, false);
        let pair = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            box_np.add("Safari on Mac", "ff68").unwrap();
            later_mtime(&p, 5);
        };
        let (admitted, ()) = tokio::join!(seat.admits_within("ff68", Duration::from_secs(3)), pair);
        assert!(admitted);
        assert!(!seat.admits_within("ff69", Duration::from_millis(300)).await);
    }

    /// A device the box moved to its ML-DSA-87 certificate while it is already at the seat is
    /// known by its record's name once the copy shows the pin; an unknown certificate is not.
    #[tokio::test]
    async fn a_seat_names_a_device_once_the_boxes_pin_reaches_it() {
        let (_temp, p) = temp();
        let box_np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let seat = NativePairing::with_store(store::TrustStore::at(p.clone(), true), None, false);
        let (name, pin, other) = ([0xa1; 32], [0xb2; 32], [0xc3; 32]);
        let confirm = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            box_np.add("Deck", &hex::encode(name)).unwrap();
            assert!(box_np.hold_pin(&name, &pin));
            assert_eq!(box_np.device_name(&pin, None), Some(name));
            later_mtime(&p, 5);
        };
        let wait = Duration::from_secs(3);
        let (named, ()) = tokio::join!(seat.pinned_name_within(&pin, wait), confirm);
        assert_eq!(named, Some(name));
        let unknown = seat
            .pinned_name_within(&other, Duration::from_millis(300))
            .await;
        assert_eq!(unknown, Some(other));
    }

    /// A paired-devices file of a host that moved apps off their P-256 certificates loads whole. An
    /// app whose new pin is held is known by its ML-DSA-87 certificate, whose first proof makes it
    /// the record's pin; one that had moved stays moved. Each keeps its name and its access.
    #[test]
    fn a_store_that_still_holds_a_held_pin_loads() {
        let (_temp, p) = temp();
        let file = r#"{"clients":[
            {"name":"Deck","fingerprint":"aa11","grants":3,"grants_rev":1,
             "next_pin":"bb22","next_pin_proven":true},
            {"name":"Phone","fingerprint":"cc33","pin":"dd44","key_algorithm":"mldsa87"},
            {"name":"Couch","fingerprint":"ee55","next_pin":"ff66"}]}"#;
        std::fs::write(&p, file).unwrap();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let listed = |np: &NativePairing| {
            let records = np.list().into_iter();
            records.map(|c| (c.fingerprint, c.pin)).collect::<Vec<_>>()
        };
        let record = |name: &str, pin: Option<&str>| (name.to_string(), pin.map(str::to_string));
        assert_eq!(
            listed(&np),
            [
                record("aa11", None),
                record("cc33", Some("dd44")),
                record("ee55", None),
            ]
        );

        let mldsa87 = Some(crate::https::KeyAlgorithm::MlDsa87);
        for (shown, name) in [("bb22", "aa11"), ("dd44", "cc33")] {
            assert_eq!(np.device_hex(shown, mldsa87).as_deref(), Some(name));
            assert_eq!(np.device_hex(name, mldsa87), None, "the old key is retired");
        }
        let now = crate::clock::unix_secs();
        assert_eq!(np.admits("aa11", now), Some(3));
        assert_eq!(np.admits("cc33", now), Some(GRANT_ALL));
        assert!(np.listed("ee55"), "an unproven offer costs no record");
        let reopened = NativePairing::load_with(Some(p), None, false).unwrap();
        assert_eq!(listed(&reopened)[0], record("aa11", Some("bb22")));
    }

    /// A box file that is missing or garbled says nothing: the seat's sessions stay until the
    /// box's list reads again, and an empty list is an answer.
    #[test]
    fn a_seat_hosts_watch_ignores_a_box_file_it_cannot_read() {
        let (_temp, p) = temp();
        let box_np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        box_np.add("Living Room", "ff67").unwrap();
        let seat = NativePairing::with_store(store::TrustStore::at(p.clone(), true), None, false);
        let rx = seat.subscribe("ff67");

        std::fs::write(&p, b"{").unwrap();
        later_mtime(&p, 5);
        seat.republish_watched();
        assert!(!rx.borrow().revoked, "a garbled file says nothing");
        std::fs::remove_file(&p).unwrap();
        seat.republish_watched();
        assert!(!rx.borrow().revoked, "a missing file says nothing");

        box_np.remove("ff67").unwrap();
        later_mtime(&p, 10);
        seat.republish_watched();
        assert!(rx.borrow().revoked, "an empty list is the box's answer");
    }

    /// A seat host's store is the box's file, edited in another process: a live subscriber hears
    /// a narrowed grant and an unpair once the watcher republishes.
    #[test]
    fn a_seat_hosts_watch_hears_the_boxes_edits() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let box_np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        box_np.add("Living Room", "ff66").unwrap();
        let seat = NativePairing::with_store(store::TrustStore::at(p.clone(), true), None, false);
        assert!(seat.follows_box());
        let rx = seat.subscribe("ff66");
        assert_eq!(rx.borrow().grants, GRANT_ALL);

        let stamp = |secs| later_mtime(&p, secs);
        let narrow = Access {
            grants: GRANT_GAMEPAD,
            expires_unix: None,
            until_disconnect: false,
        };
        box_np.set_access("ff66", narrow).unwrap();
        stamp(5);
        assert_eq!(rx.borrow().grants, GRANT_ALL, "nobody publishes by itself");
        seat.republish_watched();
        assert_eq!(rx.borrow().grants, GRANT_GAMEPAD);

        box_np.remove("ff66").unwrap();
        stamp(10);
        seat.republish_watched();
        assert!(rx.borrow().revoked);
    }

    /// A device that reconnects after the box extended its grant while nobody listened gets the
    /// new deadline, not the one its last session ended on.
    #[test]
    fn a_seat_subscriber_reads_the_boxes_edit_made_while_nobody_listened() {
        let (_temp, p) = temp();
        let box_np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        box_np.add("Living Room", "ee77").unwrap();
        let seat = NativePairing::with_store(store::TrustStore::at(p.clone(), true), None, false);
        let access = |expires_unix| Access {
            grants: GRANT_ALL,
            expires_unix: Some(expires_unix),
            until_disconnect: false,
        };
        let (ended, extended) = (wall_now() + 60, wall_now() + 7200);
        box_np.set_access("ee77", access(ended)).unwrap();
        later_mtime(&p, 5);
        drop(seat.subscribe("ee77"));

        box_np.set_access("ee77", access(extended)).unwrap();
        later_mtime(&p, 10);
        seat.republish_watched();
        assert_eq!(
            seat.subscribe("ee77").borrow().deadline_unix,
            Some(extended)
        );
    }

    /// Absent Moonlight record = ungoverned full control (the GameStream cert list is
    /// pairing authority). A record that exists governs as native, including expiry
    /// failing closed. Flipping the absent arm to `None` would revoke every ungoverned
    /// Moonlight pairing on upgrade.
    #[test]
    fn moonlight_effective_absent_is_ungoverned_but_a_record_governs() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        let now = wall_now();

        assert_eq!(np.effective("ab12", now), None, "native: unpaired");
        assert_eq!(
            np.moonlight_effective("ab12", now),
            Some(GRANT_ALL),
            "moonlight: ungoverned = full control"
        );

        np.add_with_access(
            "Guest Deck",
            "AB12",
            Some(Access {
                grants: GRANT_GAMEPAD,
                expires_unix: Some(now + 60),
                until_disconnect: false,
            }),
        )
        .unwrap();
        assert_eq!(np.moonlight_effective("ab12", now), Some(GRANT_GAMEPAD));
        assert_eq!(
            np.moonlight_effective("ab12", now),
            np.effective("ab12", now)
        );

        assert_eq!(np.moonlight_effective("ab12", now + 60), None);
        assert_eq!(
            np.moonlight_effective("ab12", now + 60),
            np.effective("ab12", now + 60)
        );

        // Unpair here returns ungoverned; GameStream pairing is a separate store.
        assert!(np.remove("ab12").unwrap());
        assert_eq!(np.moonlight_effective("ab12", now), Some(GRANT_ALL));
    }

    #[test]
    fn armed_window_carries_access_until_consumed() {
        use punktfunk_core::quic::GRANT_GAMEPAD;
        let (_temp, p) = temp();
        let np = NativePairing::load_with(Some(p.clone()), None, false).unwrap();
        assert_eq!(np.armed_access(), None, "disarmed = no choice");
        let choice = Access {
            grants: GRANT_GAMEPAD,
            expires_unix: Some(wall_now() + 3600),
            until_disconnect: false,
        };
        np.arm_for(Duration::from_secs(60), None, Some(choice));
        assert_eq!(np.armed_access(), Some(choice));
        np.disarm();
        assert_eq!(np.armed_access(), None, "consumed with the window");
    }
}

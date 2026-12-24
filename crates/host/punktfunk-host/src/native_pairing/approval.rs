//! Pending-knock queue and delegated operator approval.
//!
//! Owns the pending-knock [`Mutex`] and the change [`Notify`] that wakes a QUIC
//! connection parked in [`ApprovalQueue::wait_for_decision`] when an operator
//! acts.
//!
//! Blind to the trust store: whether a fingerprint is paired is injected into
//! [`ApprovalQueue::wait_for_decision`] as an `is_paired` closure. The facade
//! persists the pairing; this queue records the admitted knock generation and
//! clears the entry ([`ApprovalQueue::admit_and_clear`]).

pub use punktfunk_core::provenance::KnockSource;
use punktfunk_core::provenance::{classify_with, is_mesh_iface, limit_key};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Unpaired identified knock held for console approval.
/// In-memory only: a restart drops it and the device knocks again; entries
/// expire after [`PENDING_TTL`].
struct Pending {
    id: u32,
    name: String,
    fp_hex: String,
    requested_at: Instant,
    /// QUIC-validated knock source, used for the per-source cap. `None` if unknown.
    src_ip: Option<IpAddr>,
    /// [`Via::classify`] of `src_ip`, when the knock arrived.
    source: KnockSource,
    /// The page server and page the knock came through.
    via: Via,
    /// True while [`ApprovalQueue::wait_for_decision`] holds this knock open.
    /// Eviction skips a parked entry unless every candidate is parked.
    parked: bool,
    /// Generation of the most recent knock for this fingerprint. A re-knock
    /// bumps it so a stale parked waiter resolves [`PairingDecision::Superseded`]
    /// — one Approve admits exactly one session.
    knock_seq: u32,
    /// The profile the knock asked for, as sent. Untrusted.
    profile: Option<String>,
    /// The ML-DSA-87 pin the latest knock offered and proved ([`ApprovalQueue::note_offer`]).
    offered: Option<[u8; 32]>,
}

#[derive(Default)]
struct PendingState {
    next_id: u32,
    items: Vec<Pending>,
    /// Fingerprint → admitted knock generation, kept after
    /// [`ApprovalQueue::admit_and_clear`] clears the pending entry. A superseded
    /// waiter that polls after the entry is gone uses this to resolve `Superseded`
    /// instead of a second `Approved`. Pruned on the pending TTL.
    admitted: Vec<(String, u32, Instant)>,
    /// Fingerprint and knock generation of each entry a newer knock evicted: its waiter times
    /// out rather than reading a refusal. The newest [`PENDING_CAP`].
    evicted: Vec<(String, u32)>,
}

/// Classify a knock's source, asking this host's routing table about a 100.64/10 peer. `None` is
/// [`KnockSource::Wan`]: an admission rule reading an unknown address must refuse, not admit.
pub fn classify_source(ip: Option<IpAddr>) -> KnockSource {
    classify_with(ip, routes_over_mesh)
}

/// What a page server said about the browser behind a session, in
/// [`punktfunk_core::provenance::CLIENT_ADDR_HEADER`]. The header's presence is the fact; the
/// address it names is the page server's word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Relay {
    /// No header: the peer is the client itself.
    #[default]
    Direct,
    /// Relayed for the browser at this address.
    For(IpAddr),
    /// Relayed, and the address is `unknown` or does not parse.
    Unnamed,
}

impl Relay {
    /// The header's value, `None` when the request carries none.
    pub fn from_header(value: Option<&str>) -> Relay {
        match value {
            None => Relay::Direct,
            Some(v) => v.trim().parse().map_or(Relay::Unnamed, Relay::For),
        }
    }

    pub fn is_relayed(self) -> bool {
        self != Relay::Direct
    }
}

/// [`classify_source`] of `peer`, unless a page server relayed it. Relayed is
/// [`KnockSource::Wan`] whatever either address says: a proxy in front of the page server shows it
/// a private peer for a visitor from the internet.
pub fn classify_relayed(peer: Option<IpAddr>, relay: Relay) -> KnockSource {
    match relay {
        Relay::Direct => classify_source(peer),
        Relay::For(_) | Relay::Unnamed => KnockSource::Wan,
    }
}

/// How a browser session reached the host besides its peer address: the page server that relayed
/// it, and the page that opened it. The native plane has neither ([`Via::DIRECT`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Via {
    pub relay: Relay,
    /// The page's `Origin`, sanitised. `None` from a client that is not a page.
    pub origin: Option<String>,
    /// `origin` is public and this host does not know it. Its knocks are strict.
    pub unfamiliar_origin: bool,
}

impl Via {
    pub const DIRECT: Via = Via {
        relay: Relay::Direct,
        origin: None,
        unfamiliar_origin: false,
    };

    /// Characters of a page's `Origin` a session keeps; a longer one is cut to this.
    pub const ORIGIN_CAP: usize = 128;

    /// An origin a pairing record may keep and vouch for: never `null`, which any sandboxed
    /// frame sends, and shorter than [`Self::ORIGIN_CAP`], so never one cut to fit.
    pub fn of_record(origin: &str) -> bool {
        origin != "null" && origin.chars().count() < Self::ORIGIN_CAP
    }

    /// The class a knock or pairing attempt over this path takes: strict when a page server
    /// relayed it or an unfamiliar public page opened it, else `peer`'s own.
    pub fn classify(&self, peer: Option<IpAddr>) -> KnockSource {
        if self.unfamiliar_origin {
            return KnockSource::Wan;
        }
        classify_relayed(peer, self.relay)
    }
}

/// The host routes its replies to `peer` out of a mesh VPN's interface. A handshake needs those
/// replies, so a CGNAT neighbour that borrows a mesh address never completes one. A UDP
/// `connect` looks the route up without sending; any failure reads as not the mesh.
fn routes_over_mesh(peer: Ipv4Addr) -> bool {
    let Ok(src) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| {
        s.connect((peer, 9))?;
        s.local_addr()
    }) else {
        return false;
    };
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .any(|i| i.ip() == src.ip() && is_mesh_iface(&i.name, i.ip()))
}

/// Pending-approval snapshot for the management API.
pub struct PendingRequest {
    /// Per-process id for approve/deny; stable for this entry's lifetime.
    pub id: u32,
    /// Client `Hello` name, or fingerprint-derived if missing.
    pub name: String,
    /// Hex SHA-256 of the knocking client's certificate; approval pins this.
    pub fingerprint: String,
    pub age_secs: u64,
    /// Where the knock arrived from. A bare approve is refused for [`KnockSource::Wan`].
    pub source: KnockSource,
    /// A page server relayed it, so `source` is [`KnockSource::Wan`] whatever its address.
    pub relayed: bool,
    /// The page that opened the session, when a page did.
    pub origin: Option<String>,
    /// That page is public and this host does not know it, so `source` is [`KnockSource::Wan`].
    pub unfamiliar_origin: bool,
    /// The profile id the knock named, unchecked.
    pub profile: Option<String>,
}

/// Outcome of a `wait_for_decision` park on an unpaired knock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingDecision {
    /// Fingerprint is now paired; admit the session.
    Approved,
    /// Operator denied, or the pending entry dropped without pairing.
    Denied,
    /// Wait window elapsed; the device can knock again.
    TimedOut,
    /// A newer knock from the same fingerprint replaced this one; close this
    /// connection. Approval admits only the newest parked waiter.
    Superseded,
}

/// Drop pending knocks older than this; a stale entry must not stay approvable.
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);
/// Hard cap on the pending list so a LAN scanner cannot grow it unboundedly.
pub(super) const PENDING_CAP: usize = 32;
/// Max pending knocks one source may occupy so one host cannot fill the queue. A source is
/// [`limit_key`]'s: a public IPv6 peer's /64, any other address itself. QUIC
/// address-validates the source, so this is not off-path spoofable.
pub(super) const MAX_PENDING_PER_IP: usize = 4;
/// Ceiling on the test-only ready wait. A spawn that panics before parking must fail
/// the test, not stall the job until CI times out.
#[cfg(test)]
const WAITER_READY_LIMIT: Duration = Duration::from_secs(5);

pub(super) struct ApprovalQueue {
    pending: Mutex<PendingState>,
    /// Fired when a fingerprint is paired, a pending knock is denied, or a re-knock supersedes
    /// a parked one.
    changed: Notify,
    #[cfg(test)]
    waiter_ready_generation: AtomicU64,
    #[cfg(test)]
    waiter_ready_changed: Notify,
}

impl ApprovalQueue {
    pub(super) fn new() -> ApprovalQueue {
        ApprovalQueue {
            pending: Mutex::new(PendingState::default()),
            changed: Notify::new(),
            #[cfg(test)]
            waiter_ready_generation: AtomicU64::new(0),
            #[cfg(test)]
            waiter_ready_changed: Notify::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn waiter_ready_generation(&self) -> u64 {
        self.waiter_ready_generation.load(Ordering::Acquire)
    }

    /// Park until a [`Self::wait_for_decision`] newer than `previous` is armed on the
    /// notifier, so a test can approve without racing the waiter. A waiter that never
    /// arms fails the test rather than hanging the job.
    #[cfg(test)]
    pub(super) async fn wait_for_waiter_ready(&self, previous: u64) {
        let armed = async {
            loop {
                let notified = self.waiter_ready_changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.waiter_ready_generation.load(Ordering::Acquire) > previous {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(WAITER_READY_LIMIT, armed)
            .await
            .expect("no knock parked on the approval queue");
    }

    /// Admitted-generation markers share the pending TTL; they only matter while
    /// a superseded waiter could still be parked.
    fn expire_pending(pending: &mut PendingState) {
        pending
            .items
            .retain(|p| p.requested_at.elapsed() < PENDING_TTL);
        pending
            .admitted
            .retain(|(_, _, at)| at.elapsed() < PENDING_TTL);
    }

    /// Index of the entry to evict, optionally restricted to one source ([`limit_key`]):
    /// least-recently-active non-parked, else oldest parked. `None` if empty.
    fn evict_index(items: &[Pending], only_ip: Option<IpAddr>) -> Option<usize> {
        let pick = |allow_parked: bool| {
            items
                .iter()
                .enumerate()
                .filter(|(_, p)| only_ip.is_none_or(|ip| p.src_ip.map(limit_key) == Some(ip)))
                .filter(|(_, p)| allow_parked || !p.parked)
                .min_by_key(|(_, p)| p.requested_at)
                .map(|(i, _)| i)
        };
        pick(false).or_else(|| pick(true))
    }

    /// Record an unpaired knock. Same fingerprint refreshes in place and bumps
    /// generation so older parked waiters resolve `Superseded`. Bounded by
    /// [`MAX_PENDING_PER_IP`] of `src_ip` then [`PENDING_CAP`]; an evicted entry's waiter
    /// resolves `TimedOut` at once, so parked knocks stay within the caps. The name is untrusted.
    /// A relayed knock and one from an unfamiliar public page are strict ([`Via::classify`]).
    pub(super) fn note_pending(
        &self,
        name: &str,
        fp_hex: &str,
        src_ip: Option<IpAddr>,
        via: &Via,
        profile: Option<&str>,
    ) -> u32 {
        let name = super::sanitize_device_name(name, fp_hex);
        let source = via.classify(src_ip);
        let mut pending = self.pending.lock().unwrap();
        Self::expire_pending(&mut pending);
        if let Some(p) = pending
            .items
            .iter_mut()
            .find(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex))
        {
            p.requested_at = Instant::now();
            p.name = name;
            // This knock's address, not the first one's. A device that knocked from the couch and
            // came back from the internet inside the TTL would otherwise still read as LAN, and a
            // bare approve would admit it.
            p.src_ip = src_ip;
            p.source = source;
            p.via = via.clone();
            p.profile = profile.map(str::to_string);
            p.offered = None;
            p.knock_seq = p.knock_seq.wrapping_add(1);
            let seq = p.knock_seq;
            drop(pending);
            // Wake the previous parked waiter so it sees Superseded now, not at timeout.
            self.changed.notify_waiters();
            return seq;
        }
        // Drop a leftover admitted-generation marker from a prior pair→unpair of this fp.
        pending
            .admitted
            .retain(|(fp, _, _)| !fp.eq_ignore_ascii_case(fp_hex));
        pending
            .evicted
            .retain(|(fp, _)| !fp.eq_ignore_ascii_case(fp_hex));
        let before = pending.items.len();
        let evict = |pending: &mut PendingState, i: usize| {
            let gone = pending.items.remove(i);
            pending.evicted.push((gone.fp_hex, gone.knock_seq));
            let excess = pending.evicted.len().saturating_sub(PENDING_CAP);
            pending.evicted.drain(..excess);
        };
        if let Some(ip) = src_ip.map(limit_key) {
            if pending
                .items
                .iter()
                .filter(|p| p.src_ip.map(limit_key) == Some(ip))
                .count()
                >= MAX_PENDING_PER_IP
            {
                if let Some(i) = Self::evict_index(&pending.items, Some(ip)) {
                    evict(&mut pending, i);
                }
            }
        }
        // Vec order is not recency after in-place refreshes; pick explicitly.
        if pending.items.len() >= PENDING_CAP {
            if let Some(i) = Self::evict_index(&pending.items, None) {
                evict(&mut pending, i);
            }
        }
        let evicted = pending.items.len() != before;
        let id = pending.next_id;
        pending.next_id = pending.next_id.wrapping_add(1);
        pending.items.push(Pending {
            id,
            name,
            fp_hex: fp_hex.to_string(),
            requested_at: Instant::now(),
            src_ip,
            source,
            via: via.clone(),
            parked: false,
            knock_seq: 0,
            profile: profile.map(str::to_string),
            offered: None,
        });
        drop(pending);
        if evicted {
            // Wake the evicted entry's parked waiter so it ends as timed out now, not later.
            self.changed.notify_waiters();
        }
        0
    }

    /// Keep the ML-DSA-87 pin that knock `knock_seq` of `fp_hex` offered, for its approval to
    /// hold. The caller checked the offered key's signature naming `fp_hex`.
    pub(super) fn note_offer(&self, fp_hex: &str, knock_seq: u32, pin: [u8; 32]) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(p) = pending
            .items
            .iter_mut()
            .find(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex) && p.knock_seq == knock_seq)
        {
            p.offered = Some(pin);
        }
    }

    /// Gated on `knock_seq` so a superseded waiter's Drop cannot unmark the newer waiter.
    pub(super) fn set_parked(&self, fp_hex: &str, knock_seq: u32, parked: bool) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(p) = pending
            .items
            .iter_mut()
            .find(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex) && p.knock_seq == knock_seq)
        {
            p.parked = parked;
        }
    }

    fn knock_seq_of(&self, fp_hex: &str) -> Option<u32> {
        let pending = self.pending.lock().unwrap();
        pending
            .items
            .iter()
            .find(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex))
            .map(|p| p.knock_seq)
    }

    fn admitted_seq(&self, fp_hex: &str) -> Option<u32> {
        let pending = self.pending.lock().unwrap();
        pending
            .admitted
            .iter()
            .find(|(fp, _, _)| fp.eq_ignore_ascii_case(fp_hex))
            .map(|(_, seq, _)| *seq)
    }

    pub(super) fn pending(&self) -> Vec<PendingRequest> {
        let mut pending = self.pending.lock().unwrap();
        Self::expire_pending(&mut pending);
        pending
            .items
            .iter()
            .map(|p| PendingRequest {
                id: p.id,
                name: p.name.clone(),
                fingerprint: p.fp_hex.clone(),
                age_secs: p.requested_at.elapsed().as_secs(),
                source: p.source,
                relayed: p.via.relay.is_relayed(),
                origin: p.via.origin.clone(),
                unfamiliar_origin: p.via.unfamiliar_origin,
                profile: p.profile.clone(),
            })
            .collect()
    }

    /// Expires stale entries first, so this also reports a parked knock as live.
    pub(super) fn pending_contains(&self, fp_hex: &str) -> bool {
        let mut pending = self.pending.lock().unwrap();
        Self::expire_pending(&mut pending);
        pending
            .items
            .iter()
            .any(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex))
    }

    /// Whether a newer knock evicted `fp_hex`'s entry of generation `seq`; the record goes.
    fn take_evicted(&self, fp_hex: &str, seq: u32) -> bool {
        let mut pending = self.pending.lock().unwrap();
        let found = (pending.evicted.iter())
            .position(|(fp, s)| *s == seq && fp.eq_ignore_ascii_case(fp_hex));
        found.map(|i| pending.evicted.remove(i)).is_some()
    }

    /// Where pending `id` knocked from and the path it took, or `None` if the entry is gone. Read
    /// before admitting: a bare approve must refuse a strict knock.
    pub(super) fn source_of(&self, id: u32) -> Option<(KnockSource, Via)> {
        let mut pending = self.pending.lock().unwrap();
        Self::expire_pending(&mut pending);
        pending
            .items
            .iter()
            .find(|p| p.id == id)
            .map(|p| (p.source, p.via.clone()))
    }

    /// Name, fingerprint and offered pin of pending `id` without removing it. `None` if missing
    /// or expired. The facade must pair in the trust store before
    /// [`Self::admit_and_clear`]; removing here first would let a waiter observe
    /// "neither pending nor paired" and treat approval as denial.
    pub(super) fn read_entry(&self, id: u32) -> Option<(String, String, Option<[u8; 32]>)> {
        let mut pending = self.pending.lock().unwrap();
        Self::expire_pending(&mut pending);
        pending
            .items
            .iter()
            .find(|p| p.id == id)
            .map(|p| (p.name.clone(), p.fp_hex.clone(), p.offered))
    }

    /// Record which knock generation this pairing admits, clear the pending entry,
    /// then wake waiters. The caller must have pinned the fingerprint in the
    /// trust store first so a woken waiter sees paired=true and no longer pending.
    pub(super) fn admit_and_clear(&self, fp_hex: &str) {
        {
            let mut pending = self.pending.lock().unwrap();
            let admitted_seq = pending
                .items
                .iter()
                .find(|p| p.fp_hex.eq_ignore_ascii_case(fp_hex))
                .map(|p| p.knock_seq);
            if let Some(seq) = admitted_seq {
                pending
                    .admitted
                    .retain(|(fp, _, _)| !fp.eq_ignore_ascii_case(fp_hex));
                pending
                    .admitted
                    .push((fp_hex.to_string(), seq, Instant::now()));
            }
            pending
                .items
                .retain(|p| !p.fp_hex.eq_ignore_ascii_case(fp_hex));
        }
        // After pin + pending-clear so a waiter observes the settled state.
        self.changed.notify_waiters();
    }

    /// Drop a pending knock. The next knock re-creates an entry — not a blocklist.
    pub(super) fn deny_pending(&self, id: u32) -> bool {
        let removed = {
            let mut pending = self.pending.lock().unwrap();
            let before = pending.items.len();
            pending.items.retain(|p| p.id != id);
            pending.items.len() != before
        };
        if removed {
            // Wake a parked waiter so it returns Denied now, not at timeout.
            self.changed.notify_waiters();
        }
        removed
    }

    /// Park until an operator decides on `fp_hex`, up to `timeout`.
    ///
    /// `knock_seq` is the generation [`Self::note_pending`] returned for this
    /// connection. `is_paired` is injected by the facade. Holds no lock across
    /// the await.
    pub(super) async fn wait_for_decision(
        &self,
        fp_hex: &str,
        knock_seq: u32,
        timeout: Duration,
        is_paired: impl Fn(&str) -> bool,
    ) -> PairingDecision {
        self.set_parked(fp_hex, knock_seq, true);
        struct ParkGuard<'a> {
            q: &'a ApprovalQueue,
            fp: &'a str,
            seq: u32,
        }
        impl Drop for ParkGuard<'_> {
            fn drop(&mut self) {
                self.q.set_parked(self.fp, self.seq, false);
            }
        }
        let _park = ParkGuard {
            q: self,
            fp: fp_hex,
            seq: knock_seq,
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            // Arm and enable before re-reading state so an approve/deny between
            // the check and the await cannot be lost.
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            #[cfg(test)]
            {
                self.waiter_ready_generation.fetch_add(1, Ordering::Release);
                self.waiter_ready_changed.notify_waiters();
            }

            // Once a newer knock owns the fingerprint this connection must never
            // be admitted, even if approval lands before we wake.
            match self.knock_seq_of(fp_hex) {
                Some(cur) if cur != knock_seq => return PairingDecision::Superseded,
                _ => {}
            }
            if is_paired(fp_hex) {
                // Tie-break on the admitted marker: a superseded waiter that first
                // polls after pairing sees the same paired/no-entry state as the winner.
                match self.admitted_seq(fp_hex) {
                    Some(adm) if adm != knock_seq => return PairingDecision::Superseded,
                    _ => return PairingDecision::Approved,
                }
            }
            if !self.pending_contains(fp_hex) {
                // Cleared-pending can be a denial or the facade's pin-then-clear
                // gap. Re-check is_paired; the facade pins before it clears.
                if is_paired(fp_hex) {
                    match self.admitted_seq(fp_hex) {
                        Some(adm) if adm != knock_seq => return PairingDecision::Superseded,
                        _ => return PairingDecision::Approved,
                    }
                }
                if self.take_evicted(fp_hex, knock_seq) {
                    return PairingDecision::TimedOut;
                }
                return PairingDecision::Denied;
            }

            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep_until(deadline) => return PairingDecision::TimedOut,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A parked knock that a newer one evicts ends at once, as timed out and not refused, so
    /// parked knocks never outnumber the entries the caps allow. The others stay parked.
    #[tokio::test]
    async fn an_evicted_parked_knock_ends_at_once() {
        let q = Arc::new(ApprovalQueue::new());
        let ip = Some(IpAddr::from([192, 168, 1, 44]));
        let mut parked = Vec::new();
        for i in 0..MAX_PENDING_PER_IP {
            let fp = format!("aa{i:02}");
            let seq = q.note_pending("knock", &fp, ip, &Via::DIRECT, None);
            let ready = q.waiter_ready_generation();
            let waiter = q.clone();
            parked.push(tokio::spawn(async move {
                waiter
                    .wait_for_decision(&fp, seq, Duration::from_secs(60), |_| false)
                    .await
            }));
            q.wait_for_waiter_ready(ready).await;
        }
        q.note_pending("knock", "bb00", ip, &Via::DIRECT, None);
        let oldest = tokio::time::timeout(Duration::from_secs(5), parked.remove(0))
            .await
            .expect("an evicted knock ends at once");
        assert_eq!(oldest.unwrap(), PairingDecision::TimedOut);
        assert!(parked.iter().all(|w| !w.is_finished()));
    }
}

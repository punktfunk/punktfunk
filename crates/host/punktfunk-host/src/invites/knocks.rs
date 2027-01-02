//! The devices that ask to be let in through an invite: from a knock the invite server forwards,
//! over the operator's answer, to the QUIC handshake that proves the device's key.
//!
//! A knock only claims a fingerprint. Approving it keeps an approval in memory, and the pairing
//! record is written once a handshake proved that fingerprint ([`Invites::admit`]). From then on
//! the device comes back on its rejoin token for as long as its pairing record is in force.
//! These devices never enter the queue of devices that knock over QUIC.

use super::{Invite, Invites, Reply, State};
use crate::seats::hosts::{Answer as HostAnswer, Forwarded, Seats, Target};
use crate::seats::Caller;
use crate::vdisplay::policy::{ClientOverlay, DisplayPolicy, ModeConflict, Topology};
use anyhow::Context;
use pf_invite::seal::{self, Answer, Denial};
use pf_invite::{Addrs, InviteId};
use punktfunk_core::provenance::{is_cgnat, is_public_v4};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// How long a device stays listed after its last knock, and how long an approval waits for the
/// device's handshake. A phone knocks no more while its user is in the chat to send the code.
pub(super) const KEPT: Duration = Duration::from_secs(600);
/// Devices that wait for the operator at one invite. The invite server forwards more, so that the
/// next one hears why it can't.
const MAX_WAITING: usize = 8;
/// How long a door waits for its copy of the display settings to show a row the owner's host
/// holds: twice the 2 s between the supervisor's copies.
const COPY_WAIT: Duration = Duration::from_secs(4);
const COPY_POLL: Duration = Duration::from_millis(100);
/// Knocks an invite remembers, 12 bytes each. A join sends a few, a long wait for the operator 40.
const MAX_HEARD: usize = 4096;

/// A device this host let in through an invite.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Device {
    /// The [`Invite::id`] the device last came through.
    pub(super) invite: String,
    /// Hex SHA-256 of the certificate the device proved.
    pub(super) fingerprint: String,
    pub(super) rejoin: [u8; 16],
    pub(super) admitted_unix: i64,
}

/// A device that knocks, as its last knock described it. The name, the platform and the
/// fingerprint are the device's own claims.
#[derive(Clone)]
pub(crate) struct Knocker {
    /// The id the device gave its join. Its answers and punch packets go by it.
    pub(super) id: [u8; 16],
    /// The entry's name in the management API, made by the host: a device can't choose which
    /// entry an approval means.
    entry: [u8; 16],
    /// SHA-256 of the certificate the device says it will dial with.
    pub(super) fingerprint: [u8; 32],
    pub(crate) name: String,
    pub(crate) platform: String,
    /// The addresses the invite server saw the device at.
    addrs: Addrs,
    local: Vec<SocketAddr>,
    /// Marks the punch packets of this knock, in both directions.
    pub(super) tag: [u8; 8],
    pub(super) standing: Standing,
    pub(crate) first_unix: i64,
    last: Instant,
}

/// Where a knock stands. `rejoin` is the token the device's answer carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    /// The operator has not decided.
    Waiting,
    /// The operator approved the device, which has until this moment to complete a handshake.
    Approved { until: Instant, rejoin: [u8; 16] },
    /// The device proved its key and has a pairing record.
    Paired { rejoin: [u8; 16] },
}

impl Standing {
    pub(super) fn rejoin(&self) -> Option<[u8; 16]> {
        match *self {
            Standing::Waiting => None,
            Standing::Approved { rejoin, .. } | Standing::Paired { rejoin } => Some(rejoin),
        }
    }
}

/// The nonces of the knocks an invite took, oldest first, while the host runs. The invite server
/// can keep a sealed knock and send it again later. Taken twice, it would have this host punch to
/// that address whenever the server likes.
#[derive(Clone, Default)]
pub(super) struct Heard(VecDeque<[u8; 12]>);

impl Heard {
    /// Remembers `nonce`. `false` when it was there already.
    fn first_time(&mut self, nonce: [u8; 12]) -> bool {
        if self.0.contains(&nonce) {
            return false;
        }
        if self.0.len() == MAX_HEARD {
            self.0.pop_front();
        }
        self.0.push_back(nonce);
        true
    }
}

/// What a seat's host is asked for a device that came through an invite, so that the routers
/// between them let the two reach each other: the body of `POST invites/path`.
#[derive(Serialize)]
pub(crate) struct PathAsk {
    /// The invite server.
    server: SocketAddr,
    /// Where the device's connection to this host comes from.
    device: SocketAddr,
    /// The tag of its knock's punch packets, as 16 hex characters.
    tag: String,
}

/// The display settings of a device that shares the operator's screen.
fn shared_screen_row() -> ClientOverlay {
    let mut row = ClientOverlay::default();
    row.mode_conflict = Some(ModeConflict::Join);
    row.topology = Some(Topology::Extend);
    row.joins_desk = Some(true);
    row
}

/// Sets `joins_desk` on the row of `record` when nothing else is missing from what an invite
/// writes. Any other row holds what the operator chose. True if the policy changed.
fn complete_row(policy: &mut DisplayPolicy, record: &str) -> bool {
    let mut incomplete = shared_screen_row().console_write(None);
    incomplete.joins_desk = None;
    let row = policy.clients.get_mut(record);
    let Some(row) = row.filter(|row| **row == incomplete) else {
        return false;
    };
    row.joins_desk = Some(true);
    true
}

/// The route of the display settings of the device `record`.
fn display_route(record: &str) -> String {
    format!("display/clients/{record}")
}

/// `call` on the owner's host behind a door. Wakes no one: a device that isn't let in yet starts
/// nobody's session.
async fn ask_owner(seats: &Arc<dyn Seats>, call: Forwarded) -> HostAnswer {
    crate::mgmt::owner::call_seat(seats.clone(), Target::Owner, Caller::Admin, call).await
}

/// The display settings the owner's host holds for the device `record`, empty without a row.
async fn owners_row(seats: &Arc<dyn Seats>, record: &str) -> anyhow::Result<ClientOverlay> {
    let stored = body_of(ask_owner(seats, Forwarded::get(display_route(record))).await)
        .context("read the device's display settings on the owner's host")?;
    Ok(serde_json::from_slice(&stored)?)
}

/// Whether `row` is what an invite writes, and so holds no choice of the operator's.
fn from_invite(row: &ClientOverlay) -> bool {
    let whole = shared_screen_row().console_write(None);
    let mut row = row.clone();
    row.joins_desk = row.joins_desk.or(whole.joins_desk);
    row == whole
}

/// Whether `ip` is an address on the internet. A test's device is on this machine.
fn is_outside(ip: Ipv4Addr) -> bool {
    is_public_v4(ip) || is_test(ip)
}

fn is_test(ip: Ipv4Addr) -> bool {
    cfg!(test) && ip.is_loopback()
}

impl Knocker {
    /// The entry's id in the management API. It stays while the device keeps knocking.
    pub(crate) fn id(&self) -> String {
        hex::encode(self.entry)
    }

    /// Whether a knock that claims `fingerprint` comes from this entry's device: in the same
    /// join, or from an address it knocked from before. Anyone can claim a fingerprint, so a
    /// knock from elsewhere is an entry of its own and changes nothing here.
    fn is(&self, fingerprint: &[u8; 32], id: &[u8; 16], addrs: &Addrs) -> bool {
        let seen = |ip| self.addrs.iter().any(|a| a.ip() == ip);
        self.fingerprint == *fingerprint && (self.id == *id || addrs.iter().any(|a| seen(a.ip())))
    }

    /// The code the device shows its user, for the operator to compare.
    pub(crate) fn code(&self) -> String {
        punktfunk_core::fp::device_code(&self.fingerprint)
    }

    pub(crate) fn approved(&self) -> bool {
        matches!(self.standing, Standing::Approved { .. })
    }

    /// Whether the device waits for the operator or for its own handshake.
    pub(crate) fn asks(&self) -> bool {
        !matches!(self.standing, Standing::Paired { .. })
    }

    /// Where to punch. The device's local addresses count only when it sits behind the router
    /// this host sits behind, at `host`.
    pub(super) fn targets(&self, host: &Addrs) -> Vec<SocketAddr> {
        let ip = |addrs: &Addrs| addrs.v4.map(|a| *a.ip());
        let one_router = ip(host).is_some() && ip(host) == ip(&self.addrs);
        let public = self.addrs.v4.filter(|a| is_outside(*a.ip()));
        let local = self.local.iter().filter(|a| match a {
            SocketAddr::V4(a) => {
                let ip = *a.ip();
                one_router && (ip.is_private() || ip.is_link_local() || is_cgnat(ip) || is_test(ip))
            }
            SocketAddr::V6(_) => false,
        });
        let public = public.map(SocketAddr::V4).into_iter();
        public
            .chain(local.copied())
            .filter(|a| a.port() != 0)
            .collect()
    }
}

impl Invite {
    pub(super) fn is_open(&self) -> bool {
        crate::clock::unix_secs() < self.expires_unix
    }

    /// Drops the devices that went quiet, and turns an approval nobody used back into a
    /// question.
    pub(super) fn tidy(&mut self, now: Instant) {
        for k in &mut self.knocks {
            if matches!(k.standing, Standing::Approved { until, .. } if until <= now) {
                k.standing = Standing::Waiting;
            }
        }
        self.knocks.retain(|k| now < k.last + KEPT || k.approved());
    }
}

impl State {
    /// The device the operator decides on: listed at an open invite and not let in yet.
    fn asking(&mut self, id: &str, knock: &str) -> Option<(usize, usize)> {
        let at = self.invites.iter().position(|i| i.id == id)?;
        let invite = &mut self.invites[at];
        invite.tidy(Instant::now());
        let mut asking = invite.knocks.iter();
        let k = asking.position(|k| k.asks() && k.id() == knock)?;
        self.invites[at].is_open().then_some((at, k))
    }

    /// The live approval of the device that proved `proven`: its invite, its knock there and its
    /// rejoin token. The latest knock counts when the operator approved two.
    fn approved(&self, proven: &[u8; 32]) -> Option<(usize, usize, [u8; 16])> {
        let now = Instant::now();
        let open = self.invites.iter().enumerate().filter(|(_, i)| i.is_open());
        let knocks = open.flat_map(|(at, i)| i.knocks.iter().enumerate().map(move |k| (at, k)));
        let live = knocks.filter_map(|(at, (k, knocker))| match knocker.standing {
            Standing::Approved { until, rejoin }
                if now < until && knocker.fingerprint == *proven =>
            {
                Some((knocker.last, (at, k, rejoin)))
            }
            _ => None,
        });
        live.max_by_key(|(last, _)| *last).map(|(_, found)| found)
    }
}

impl Invites {
    /// How many devices ask to join and are not in yet, for the tray, which learns no more.
    pub(crate) fn asking_count(&self) -> u32 {
        let open = self.list().into_iter().filter(Invite::is_open);
        let asking = open.flat_map(|i| i.knocks).filter(Knocker::asks);
        // One device can ask at two invites.
        let devices: HashSet<_> = asking.map(|k| k.fingerprint).collect();
        devices.len() as u32
    }

    /// Takes a knock the invite server forwarded, and owes the device an answer.
    pub(super) fn knocked(
        &self,
        state: &mut State,
        (invite_id, knock_id): (InviteId, [u8; 16]),
        addrs: Addrs,
        sealed: &[u8],
        now: Instant,
    ) {
        let found = state.invites.iter().position(|i| i.wire_id() == invite_id);
        let Some(at) = found else { return };
        let keys = state.invites[at].keys();
        let Some(knock) = keys.open_knock(&knock_id, sealed) else {
            tracing::debug!("invite knock does not open");
            return;
        };
        // A knock that was sealed for other addresses is a copy sent from elsewhere.
        if !knock.seen_at.iter().any(|a| addrs.iter().any(|b| a == b)) {
            tracing::debug!("invite knock from an address it does not name");
            return;
        }
        let invite = &mut state.invites[at];
        if !seal::nonce(sealed).is_some_and(|nonce| invite.heard.first_time(nonce)) {
            tracing::debug!("invite knock that was taken before");
            return;
        }
        invite.tidy(now);
        // Answers go by the knock's id, so one id names one device.
        let of_another = |k: &Knocker| k.id == knock_id && k.fingerprint != knock.fingerprint;
        if invite.knocks.iter().any(of_another) {
            tracing::debug!("invite knock under another device's id");
            return;
        }
        let mut listed = invite.knocks.iter();
        let known = listed.position(|k| k.is(&knock.fingerprint, &knock_id, &addrs));
        let standing = match self.stands(state, at, &knock, known) {
            Ok(standing) => standing,
            Err(denial) => {
                state.owe(now, (invite_id, knock_id), Answer::Denied(denial));
                return;
            }
        };
        let fp_hex = hex::encode(knock.fingerprint);
        let name = crate::native_pairing::sanitize_device_name(&knock.name, &fp_hex);
        let platform = crate::native_pairing::clean_name(&knock.platform).unwrap_or_default();
        let invite = &mut state.invites[at];
        let before = known.map(|i| invite.knocks[i].clone());
        let asks_anew =
            standing == Standing::Waiting && before.as_ref().is_none_or(|k| k.standing != standing);
        // An approved device keeps the name the operator approved.
        let (name, platform) = match &before {
            Some(k) if k.approved() => (k.name.clone(), k.platform.clone()),
            _ => (name, platform),
        };
        let knocker = Knocker {
            id: knock_id,
            entry: before.as_ref().map_or_else(rand::random, |k| k.entry),
            fingerprint: knock.fingerprint,
            name,
            platform,
            addrs,
            local: knock.local,
            tag: keys.punch_tag(&knock_id),
            standing,
            first_unix: before.map_or_else(crate::clock::unix_secs, |k| k.first_unix),
            last: now,
        };
        if asks_anew {
            tracing::info!(invite = %invite.id, name = %knocker.name, code = %knocker.code(),
                "device asks to join through an invite");
            crate::events::emit(crate::events::EventKind::InviteKnock {
                device: crate::events::DeviceRef {
                    name: knocker.name.clone(),
                    fingerprint: fp_hex.clone(),
                    plane: crate::events::Plane::Native,
                },
                code: knocker.code(),
                platform: knocker.platform.clone(),
                invite: invite.id.clone(),
                knock: knocker.id(),
            });
        }
        match known {
            Some(i) => invite.knocks[i] = knocker,
            None => invite.knocks.push(knocker),
        }

        if matches!(standing, Standing::Paired { .. }) {
            // The invite the device came through is the one that stays registered for it.
            let id = state.invites[at].id.clone();
            let moved = state.devices.iter_mut().find(|d| d.fingerprint == fp_hex);
            if let Some(device) = moved.filter(|d| d.invite != id) {
                device.invite = id;
                self.keep(state);
            }
        }
        let answer = self.answer(state, standing);
        state.owe(now, (invite_id, knock_id), answer);
    }

    /// Where `knock` stands at the invite `at`, or why it is denied. `known` is the entry of its
    /// device there.
    fn stands(
        &self,
        state: &State,
        at: usize,
        knock: &pf_invite::seal::Knock,
        known: Option<usize>,
    ) -> Result<Standing, Denial> {
        let invite = &state.invites[at];
        let keys = invite.keys();
        let fp_hex = hex::encode(knock.fingerprint);
        if invite.denied.contains(&fp_hex) {
            return Err(Denial::Declined);
        }
        let listed = known.map(|i| &invite.knocks[i]);
        let device = state.devices.iter().find(|d| d.fingerprint == fp_hex);
        if let Some(device) = device.filter(|_| self.in_force(&fp_hex)) {
            let (token, from) = (&device.rejoin, &knock.seen_at);
            let proof = keys.rejoin_proof(token, &knock.fingerprint, from);
            let shown = knock.rejoin_proof.is_some_and(|p| same(&p, &proof));
            // A device whose session was refused never got its token. It is let in without one
            // from the network its last knock came from: a new join has a new port.
            let ips = |a: &Addrs| (a.v4.map(|a| *a.ip()), a.v6.map(|a| *a.ip()));
            let let_in = listed.is_some_and(|k| !k.asks() && ips(&k.addrs) == ips(from));
            if (shown || let_in) && (invite.is_open() || self.in_use(state, &invite.id)) {
                let rejoin = device.rejoin;
                return Ok(Standing::Paired { rejoin });
            }
        }
        if !invite.is_open() {
            return Err(Denial::Ended);
        }
        if let Some(listed) = listed.filter(|k| k.asks()) {
            return Ok(listed.standing);
        }
        let waiting = |k: &&Knocker| k.standing == Standing::Waiting;
        match invite.knocks.iter().filter(waiting).count() < MAX_WAITING {
            true => Ok(Standing::Waiting),
            false => Err(Denial::TooMany),
        }
    }

    fn answer(&self, state: &State, standing: Standing) -> Answer {
        let Some(rejoin) = standing.rejoin() else {
            return Answer::Waiting;
        };
        // The one address the machine's route uses: a container bridge has none.
        let local = crate::identity::primary_local_ip().filter(|ip| ip.is_ipv4());
        Answer::Go {
            host_name: self.host_name.clone(),
            seen_at: state.seen_at,
            local: local
                .map(|ip| SocketAddr::new(ip, state.port))
                .into_iter()
                .collect(),
            rejoin,
        }
    }

    /// The operator lets the device of `knock` in, with the access the invite `id` gives.
    /// `false` when no such device asks any more.
    pub(crate) fn approve(&self, id: &str, knock: &str) -> bool {
        let mut state = self.state();
        let state = &mut *state;
        let Some((at, k)) = state.asking(id, knock) else {
            return false;
        };
        let now = Instant::now();
        let invite_id = state.invites[at].wire_id();
        let knocker = &mut state.invites[at].knocks[k];
        let rejoin = knocker.standing.rejoin().unwrap_or_else(rand::random);
        let until = now + KEPT;
        let standing = Standing::Approved { until, rejoin };
        knocker.standing = standing;
        let knock_id = knocker.id;
        let answer = self.answer(state, standing);
        // The device's next knock can be 15 s away, and a packet can be lost.
        for secs in [0, 1, 2] {
            let at = now + Duration::from_secs(secs);
            state.owe(at, (invite_id, knock_id), answer.clone());
        }
        self.changed.notify_one();
        true
    }

    /// The operator turns the device of `knock` away for the life of the invite `id`. `false`
    /// when no such device asks any more. On `Err` nothing changed.
    pub(crate) fn deny(&self, id: &str, knock: &str) -> std::io::Result<bool> {
        let mut state = self.state();
        let state = &mut *state;
        let Some((at, k)) = state.asking(id, knock) else {
            return Ok(false);
        };
        let knocker = state.invites[at].knocks[k].clone();
        let denied = hex::encode(knocker.fingerprint);
        state.invites[at].denied.push(denied);
        if let Err(e) = self.save(state) {
            state.invites[at].denied.pop();
            return Err(e);
        }
        state.invites[at].knocks.remove(k);
        state.replies.retain(|r| r.knock.1 != knocker.id);
        let knock = (state.invites[at].wire_id(), knocker.id);
        state.owe(Instant::now(), knock, Answer::Denied(Denial::Declined));
        self.changed.notify_one();
        Ok(true)
    }

    /// Whether the device of a completed QUIC handshake may in: `authorized` by its pairing
    /// record, or by a live approval of `proven`, the fingerprint of the certificate it proved.
    /// An approval writes the record `record` names, once, with the access of its invite, and
    /// sets the display settings the invite stands for. While those can't be set the device stays
    /// out, and its approval stands. A device `authorized` through another invite gets the new one's; one paired by hand
    /// keeps its own.
    pub(crate) async fn admit(
        &self,
        proven: &[u8; 32],
        record: &[u8; 32],
        authorized: bool,
    ) -> bool {
        if self.unavailable().is_some() {
            return authorized;
        }
        let record = hex::encode(record);
        let approved_at = {
            let state = self.state();
            let approved = state.approved(proven).map(|(at, ..)| &state.invites[at]);
            let proven = hex::encode(proven);
            approved.map(|i| {
                let same = |d: &Device| d.fingerprint == proven && d.invite == i.id;
                let renews = self.np.by_invite(&record) && !state.devices.iter().any(same);
                (i.id.clone(), i.grant.shares_screen, !authorized || renews)
            })
        };
        let Some((id, shares_screen, writes)) = approved_at else {
            return authorized;
        };
        // First, so no device plays without them.
        if writes {
            let set = match shares_screen {
                true => self.share_screen(&record).await,
                false => self.own_screen(&record).await,
            };
            if let Err(e) = set {
                tracing::warn!(error = %format!("{e:#}"), "invited device's display settings not saved");
                return false;
            }
        }
        // The lock guards the invites and was free until here: the operator may have closed this
        // one, and another connection of this device may have used the approval up.
        let mut state = self.state();
        let state = &mut *state;
        let approved = state.approved(proven);
        let Some((at, k, rejoin)) = approved.filter(|(at, ..)| state.invites[*at].id == id) else {
            return authorized || self.in_force(&hex::encode(proven));
        };
        let invite = &mut state.invites[at];
        if writes {
            let unix = crate::clock::unix_secs();
            let access = invite.grant.access(unix, invite.expires_unix);
            let ends_with = invite.grant.with_invite.then_some(invite.id.as_str());
            let name = &invite.knocks[k].name;
            let written = self.np.admit_invited(name, &record, access, ends_with);
            if let Err(e) = written {
                tracing::error!(error = %format!("{e:#}"), "invited device not saved");
                return false;
            }
        }
        invite.knocks[k].standing = Standing::Paired { rejoin };
        let knock_id = invite.knocks[k].id;
        // The device asks no more, wherever else its fingerprint was claimed from.
        invite
            .knocks
            .retain(|k| k.id == knock_id || k.fingerprint != *proven);
        let device = Device {
            invite: invite.id.clone(),
            fingerprint: hex::encode(proven),
            rejoin,
            admitted_unix: crate::clock::unix_secs(),
        };
        tracing::info!(invite = %device.invite, fingerprint = %device.fingerprint,
            "invited device proved its key and is let in");
        state.replies.retain(|r| r.knock.1 != knock_id);
        // A device whose pairing record ended asks the operator again, so its token goes too.
        state
            .devices
            .retain(|d| d.fingerprint != device.fingerprint && self.in_force(&d.fingerprint));
        state.devices.push(device);
        self.keep(state);
        true
    }

    /// Lets the device `record` join the stream that is live, and the desk while none is: it
    /// streams the host's monitor, or gets a screen of its own beside the monitors, which stay on.
    /// A device that has display settings of its own keeps them ([`complete_row`]).
    /// On a door the owner's host writes them, and the wait ends once the door's copy shows them
    /// ([`Self::copied`]), so placement and the seats read the same.
    async fn share_screen(&self, record: &str) -> anyhow::Result<()> {
        let row = shared_screen_row();
        let Some(seats) = &self.door else {
            self.displays.update(|policy| {
                if policy.clients.contains_key(record) {
                    return complete_row(policy, record);
                }
                let row = row.console_write(None);
                policy.clients.insert(record.to_string(), row);
                true
            })?;
            return Ok(());
        };
        // A device without a row reads as an empty one.
        if owners_row(seats, record).await?.is_empty() {
            let write = Forwarded {
                method: "PUT".into(),
                content_type: Some("application/json".into()),
                body: serde_json::to_vec(&row)?,
                ..Forwarded::get(display_route(record))
            };
            body_of(ask_owner(seats, write).await)
                .context("write the device's display settings on the owner's host")?;
        }
        self.copied(record, true).await;
        Ok(())
    }

    /// Takes back what [`Self::share_screen`] stored for the device `record`, whose new invite
    /// gives a screen of its own. Display settings the operator changed stay ([`from_invite`]).
    /// On a door the owner's host is asked only when the door's copy shows such a row.
    async fn own_screen(&self, record: &str) -> anyhow::Result<()> {
        if !self
            .displays
            .get()
            .clients
            .get(record)
            .is_some_and(from_invite)
        {
            return Ok(());
        }
        let Some(seats) = &self.door else {
            self.displays.update(|policy| {
                let shared = policy.clients.get(record).is_some_and(from_invite);
                shared && policy.clients.remove(record).is_some()
            })?;
            return Ok(());
        };
        if from_invite(&owners_row(seats, record).await?) {
            let clear = Forwarded {
                method: "DELETE".into(),
                ..Forwarded::get(display_route(record))
            };
            body_of(ask_owner(seats, clear).await)
                .context("clear the device's display settings on the owner's host")?;
        }
        self.copied(record, false).await;
        Ok(())
    }

    /// Waits until the door's copy shows the device `record` with a row, or without one. A copy
    /// slower than [`COPY_WAIT`] is no failure.
    async fn copied(&self, record: &str, with_row: bool) {
        let shows = || self.displays.get().clients.contains_key(record) == with_row;
        let copied = async {
            while !shows() {
                tokio::time::sleep(COPY_POLL).await;
            }
        };
        let _ = tokio::time::timeout(COPY_WAIT, copied).await;
    }

    /// What the device of `knock` has once it is let in through `invite`: its permissions, and
    /// whether it shares the operator's screen. One paired by hand keeps its own ([`Self::admit`]).
    pub(crate) fn terms(&self, invite: &Invite, knock: &Knocker) -> (u32, bool) {
        let given = (invite.grant.grants, invite.grant.shares_screen);
        let record = self.np.paired_as(&hex::encode(knock.fingerprint));
        let by_hand = record.filter(|record| !self.np.by_invite(record));
        let Some(record) = by_hand else { return given };
        let Some(grants) = self.np.admits(&record, crate::clock::unix_secs()) else {
            return given;
        };
        let displays = self.displays.get();
        let row = displays.clients.get(&record);
        (grants, row.and_then(|r| r.joins_desk) == Some(true))
    }

    /// [`complete_row`] for every device let in to share the screen. An invite can end before the
    /// access it gave, so a device whose invite is gone counts too. A door does nothing: the
    /// owner's host holds the rows.
    pub(super) fn complete_rows(&self) {
        let records: Vec<String> = {
            let state = self.state();
            let shares_screen = |d: &&Device| {
                let invite = state.invites.iter().find(|i| i.id == d.invite);
                invite.is_none_or(|i| i.grant.shares_screen)
            };
            let let_in = state.devices.iter().filter(shares_screen);
            let_in
                .filter_map(|d| self.np.paired_as(&d.fingerprint))
                .collect()
        };
        if self.door.is_some() || records.is_empty() {
            return;
        }
        let mut devices = 0;
        let saved = self.displays.update(|policy| {
            devices = records.iter().filter(|r| complete_row(policy, r)).count();
            devices > 0
        });
        match saved {
            Ok(true) => tracing::info!(devices, "invited devices now join the desk"),
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "invited devices' display settings not saved");
            }
        }
    }

    /// What the host of a seat is asked so that the device that proved `proven`, whose connection
    /// to this host comes from `from`, reaches that seat too. `None` when the device needs no
    /// router opened: it came through no invite, or not over the internet.
    pub(crate) fn path_ask(&self, proven: &[u8; 32], from: SocketAddr) -> Option<PathAsk> {
        let outside = matches!(from, SocketAddr::V4(a) if is_outside(*a.ip()));
        if !outside || self.unavailable().is_some() {
            return None;
        }
        let state = self.state();
        let knocks = state.invites.iter().flat_map(|i| &i.knocks);
        let let_in = knocks.filter(|k| k.fingerprint == *proven && k.standing.rejoin().is_some());
        // One device can have knocked at two invites.
        let latest = let_in.max_by_key(|k| k.last)?;
        Some(PathAsk {
            server: state.server_addr?,
            device: from,
            tag: hex::encode(latest.tag),
        })
    }

    /// Whether the device with the pairing record `record` came through an invite of this host.
    pub(crate) fn has_let_in(&self, record: &str) -> bool {
        let state = self.state();
        let mut devices = state.devices.iter();
        devices.any(|d| self.np.paired_as(&d.fingerprint).as_deref() == Some(record))
    }

    /// The pairing records of the devices that came through the invite `id` and may come back,
    /// each with the code of the certificate the device proved and when it was let in.
    pub(crate) fn devices(
        &self,
        id: &str,
    ) -> Vec<(crate::native_pairing::PairedClient, String, i64)> {
        let records = self.np.list();
        let state = self.state();
        let through = state.devices.iter().filter(|d| d.invite == id);
        through
            .filter(|d| self.in_force(&d.fingerprint))
            .filter_map(|d| {
                let name = self.np.paired_as(&d.fingerprint)?;
                let record = records.iter().find(|r| r.fingerprint == name)?.clone();
                let proven = punktfunk_core::fp::parse_hex32(&d.fingerprint)?;
                let code = punktfunk_core::fp::device_code(&proven);
                Some((record, code, d.admitted_unix))
            })
            .collect()
    }

    /// Whether the pairing record of a device this host let in still opens a session for it.
    fn in_force(&self, fp_hex: &str) -> bool {
        let unix = crate::clock::unix_secs();
        let record = self.np.paired_as(fp_hex);
        record.is_some_and(|name| self.np.admits(&name, unix).is_some())
    }

    /// Whether a device that came through the invite `id` is in a session, or left one less
    /// than the reconnect window ago.
    pub(super) fn in_use(&self, state: &State, id: &str) -> bool {
        let mut through = state.devices.iter().filter(|d| d.invite == id);
        through.any(|d| {
            let record = self.np.paired_as(&d.fingerprint);
            record.is_some_and(|name| self.np.in_session(&name))
        })
    }
}

impl State {
    fn owe(&mut self, at: Instant, knock: (InviteId, [u8; 16]), answer: Answer) {
        self.replies.push(Reply { at, knock, answer });
    }
}

/// The body of the owner's host's `200`, or why there is none.
fn body_of(answer: HostAnswer) -> anyhow::Result<Vec<u8>> {
    match answer {
        HostAnswer::Reply(200, _, body) => Ok(body),
        HostAnswer::Reply(code, ..) => anyhow::bail!("it answered {code}"),
        HostAnswer::NoSeat => anyhow::bail!("the box has no row for its owner"),
        _ => anyhow::bail!("it isn't running or doesn't answer"),
    }
}

/// Compares two rejoin proofs in the same time whatever the first difference is.
fn same(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

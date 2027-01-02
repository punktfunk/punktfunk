//! The friend invites this host made: the file they are kept in, the link each one is sent as,
//! the devices that knock through them ([`knocks`]), and the talk with the invite server and the
//! punch ([`server`]).
//!
//! An invite is open from its making until its end time or until it is closed. One whose time
//! ended stays registered while a device it let in is in a session, so that device can come
//! back; it lets no new device in. The file holds each invite's secret, its registration token
//! and the devices' rejoin tokens, which reach no log line: the types that hold one have no
//! `Debug`.

use crate::mgmt::shared::Code;
use crate::native_pairing::{Access, NativePairing};
use crate::seats::hosts::{LiveSeats, Seats};
use crate::vdisplay::policy::DisplayPolicyStore;
use pf_invite::seal::{Answer, Keys};
use pf_invite::{Addrs, InviteId};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;

#[cfg(test)]
pub(crate) mod knock_tests;
pub(crate) mod knocks;
#[cfg(test)]
mod path_tests;
pub(crate) mod server;
#[cfg(test)]
pub(crate) mod tests;

/// Punktfunk's own invite server, offered to the operator and never used until chosen.
pub(crate) const PUNKTFUNK_SERVER: &str = "invite.punktfunk.unom.io";
/// The page an invite opens in a browser. The invite follows the `#`, which no browser sends.
const WEB_PAGE: &str = "https://punktfunk.unom.io/invite#";
const LINK: &str = "punktfunk://invite/";
const DEFAULT_PORT: u16 = 9770;
/// How long an invite stays open, in seconds, unless the operator picks a time.
pub(crate) const DEFAULT_LIFETIME: i64 = 24 * 3600;
/// The longest an invite may stay open, in seconds.
pub(crate) const MAX_LIFETIME: i64 = 7 * 24 * 3600;
/// The longest host label a client reads from a link, in characters.
const MAX_NAME: usize = 64;

/// When the last open invite whose devices share the operator's screen ends, in unix seconds. The
/// capture layer has no handle to the invites and asks [`sharing_invite_open`].
static SHARING_UNTIL: AtomicI64 = AtomicI64::new(0);

/// Whether a device may yet be let in that joins the stream that is live. It has no display
/// settings until then, so the display policy says nothing of it.
#[cfg(target_os = "linux")]
pub(crate) fn sharing_invite_open() -> bool {
    crate::clock::unix_secs() < SHARING_UNTIL.load(Ordering::Relaxed)
}

/// What the operator picked for the devices of an invite: their access, and the screen they see.
/// The access runs from the moment a device is let in, so its end is worked out then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Grant {
    /// `GRANT_*` bits.
    pub(crate) grants: u32,
    /// How long a device keeps its access, in seconds. `None` is no limit.
    pub(crate) secs: Option<u64>,
    /// The access ends once the device disconnects.
    pub(crate) until_disconnect: bool,
    /// The access lasts as long as the invite. `secs` and `until_disconnect` are unset beside it.
    pub(crate) with_invite: bool,
    /// The device joins the stream that is live, and never turns the operator's monitors off
    /// ([`Invites::share_screen`]). Unset, it gets a screen by the host's own rules.
    pub(crate) shares_screen: bool,
}

impl Grant {
    /// What a device gets when the operator picked nothing.
    pub(crate) const DEFAULT: Grant = Grant {
        grants: punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY,
        secs: None,
        until_disconnect: false,
        with_invite: true,
        shares_screen: true,
    };

    /// The access of a device that is let in at `unix`, through an invite that ends at
    /// `invite_ends`.
    fn access(&self, unix: i64, invite_ends: i64) -> Access {
        let after = |secs| unix.saturating_add(i64::try_from(secs).unwrap_or(i64::MAX));
        Access {
            grants: self.grants,
            expires_unix: match self.with_invite {
                true => Some(invite_ends),
                false => self.secs.map(after),
            },
            until_disconnect: self.until_disconnect,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Invite {
    /// Names the invite in the management API. It says nothing about the secret.
    pub(crate) id: String,
    /// Only the link carries it. The invite server never sees it.
    secret: [u8; 10],
    /// Proves to the invite server that a packet about this invite comes from its host. The
    /// invite's name there is this token's hash, so no holder of the link can take the invite.
    token: [u8; 16],
    /// The invite server its links name. The invite never moves to another one.
    server: String,
    pub(crate) created_unix: i64,
    pub(crate) expires_unix: i64,
    /// What a device let in through this invite gets.
    pub(crate) grant: Grant,
    /// Hex fingerprints of the devices the operator turned away.
    denied: Vec<String>,
    #[serde(skip)]
    knocks: Vec<knocks::Knocker>,
    #[serde(skip)]
    heard: knocks::Heard,
    #[serde(skip)]
    contact: Contact,
}

impl Invite {
    /// The name the invite server knows this invite by.
    fn wire_id(&self) -> InviteId {
        pf_invite::invite_id(&self.token)
    }

    /// What the link carries: every key of the invite derives from it.
    fn code(&self) -> [u8; 20] {
        Keys::code(&self.token, &self.secret)
    }

    fn keys(&self) -> Keys {
        Keys::new(&self.code())
    }

    pub(crate) fn state(&self) -> InviteState {
        self.contact.state
    }

    /// The devices that wait for the operator or for their own handshake, oldest first.
    pub(crate) fn asking(&self) -> impl Iterator<Item = &knocks::Knocker> {
        self.knocks.iter().filter(|k| k.asks())
    }
}

/// Whether a friend who opens the link now can reach this host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InviteState {
    /// The invite server has not confirmed the invite yet.
    #[default]
    Connecting,
    /// The invite server passes knocks for this invite on to the host.
    Registered,
    /// The invite server does not answer.
    NoAnswer,
    /// The invite server speaks only a newer protocol than this host.
    HostOutdated,
    /// The invite server speaks only an older protocol than this host.
    ServerOutdated,
}

/// Where an open invite stands with the invite server.
#[derive(Clone, Copy, Default)]
struct Contact {
    state: InviteState,
    /// When to send next; `None` is now.
    due: Option<Instant>,
    /// The last packet has no answer yet.
    waiting: bool,
    /// Packets in a row that got no answer in time.
    misses: u32,
    /// Sent again for a new cookie since the last answer or timeout. A second cookie waits for
    /// the timer, so a server that only ever sends cookies can't keep the host sending.
    renewed: bool,
}

/// A closed invite the server is still told about.
struct Closing {
    wire_id: InviteId,
    token: [u8; 16],
    /// An Unregister is owed now.
    owed: bool,
    /// It was sent again for a new cookie, which happens once.
    renewed: bool,
    /// When the entry goes, set by the first Unregister.
    until: Option<Instant>,
}

/// An answer owed to a device that knocked.
struct Reply {
    at: Instant,
    /// The invite's name at the server, and the knock.
    knock: (InviteId, [u8; 16]),
    answer: Answer,
}

#[derive(Default)]
struct State {
    invites: Vec<Invite>,
    /// The devices let in through any invite, one entry for each.
    devices: Vec<knocks::Device>,
    closing: Vec<Closing>,
    replies: Vec<Reply>,
    /// The host's own addresses as the invite server sees them.
    seen_at: Addrs,
    /// The port of the socket this host serves QUIC on.
    port: u16,
    /// The IPv4 address the invite server's name resolved to, while the host is in contact with
    /// it.
    server_addr: Option<SocketAddr>,
}

/// The file, as it is read. [`Invites::save`] writes the same two lists.
#[derive(Default, Deserialize)]
struct Kept {
    invites: Vec<Invite>,
    devices: Vec<knocks::Device>,
}

impl State {
    /// What [`SHARING_UNTIL`] holds for these invites.
    fn sharing_until(&self) -> i64 {
        let sharing = self.invites.iter().filter(|i| i.grant.shares_screen);
        sharing.map(|i| i.expires_unix).max().unwrap_or(0)
    }

    /// Takes out every invite `ended` picks, to be unregistered. True if any went.
    fn end(&mut self, ended: impl Fn(&Invite) -> bool) -> bool {
        let (gone, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.invites)
            .into_iter()
            .partition(ended);
        self.invites = open;
        self.closing.extend(gone.iter().map(|i| Closing {
            wire_id: i.wire_id(),
            token: i.token,
            owed: true,
            renewed: false,
            until: None,
        }));
        !gone.is_empty()
    }
}

/// The host's own part of every link it hands out. The P-256 pin is no part of it: a join proves
/// the ML-DSA-87 key alone, and an app can't trust a pin nothing proved.
pub(crate) struct LinkHost<'a> {
    /// SHA-256 of the host's ML-DSA-87 certificate, as hex.
    pub(crate) pq: &'a str,
    pub(crate) name: &'a str,
}

pub(crate) struct Invites {
    path: PathBuf,
    /// The invite server the operator chose, as typed; empty is none.
    server: Box<dyn Fn() -> String + Send + Sync>,
    /// Why this host takes no part in invites now, whatever server is chosen.
    refused: Box<dyn Fn() -> Option<Code> + Send + Sync>,
    /// `&pq=…&name=…`, the end of every link.
    link_host: String,
    /// The host's label, as a device that is let in reads it.
    host_name: String,
    /// The pairing records, which the devices let in get.
    np: Arc<NativePairing>,
    /// The display settings each device let in gets a row of its own in.
    displays: &'static DisplayPolicyStore,
    /// Set on a door, whose `displays` is a copy: the seats, through which the owner's host
    /// writes that row.
    door: Option<Arc<dyn Seats>>,
    state: Mutex<State>,
    /// Wakes [`server::run`]: an invite was made or closed, or the server setting changed.
    changed: Notify,
    /// The way of [`Self::open_path`] to [`server::run`]. `None` until that runs.
    asks: Mutex<Option<mpsc::Sender<server::Ask>>>,
}

impl Invites {
    /// Reads the invites kept at `path`, and completes the display settings of the devices they
    /// let in. A file that can't be read counts as empty: the host serves its paired devices
    /// either way. `server` and `refused` are asked at each use.
    pub(crate) fn open(
        path: PathBuf,
        server: impl Fn() -> String + Send + Sync + 'static,
        refused: impl Fn() -> Option<Code> + Send + Sync + 'static,
        host: LinkHost,
        np: Arc<NativePairing>,
        displays: &'static DisplayPolicyStore,
    ) -> Self {
        let kept = load(&path);
        let name: String = host.name.chars().take(MAX_NAME).collect();
        let link_host = format!("&pq={}&name={}", host.pq, query_value(&name));
        let invites = Invites {
            state: Mutex::new(State {
                invites: kept.invites,
                devices: kept.devices,
                ..State::default()
            }),
            path,
            server: Box::new(server),
            refused: Box::new(refused),
            link_host,
            host_name: host.name.to_string(),
            np,
            displays,
            door: match pf_paths::seat::role().is_door() {
                true => Some(Arc::new(LiveSeats)),
                false => None,
            },
            changed: Notify::new(),
            asks: Mutex::default(),
        };
        invites.sweep(&mut invites.state());
        invites.complete_rows();
        SHARING_UNTIL.store(invites.state().sharing_until(), Ordering::Relaxed);
        invites
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The invite server the operator chose, or `None`.
    pub(crate) fn server(&self) -> Option<String> {
        let server = (self.server)();
        let server = server.trim();
        (!server.is_empty()).then(|| server.to_string())
    }

    /// Why this host takes no part in invites now: it makes none, registers none and takes no
    /// knock. The answer can change while the host runs.
    pub(crate) fn unavailable(&self) -> Option<Code> {
        (self.refused)().or_else(|| match self.server() {
            None => Some(Code("invite_no_server")),
            Some(server) => parse_server(&server)
                .is_none()
                .then_some(Code("invite_server_invalid")),
        })
    }

    /// The server setting changed: the invites made with another server close.
    pub(crate) fn server_changed(&self) {
        self.sweep(&mut self.state());
        self.changed.notify_one();
    }

    /// Takes out every invite that is over: its time ended and no device it let in is in a
    /// session, or the setting no longer names the server its links name.
    fn sweep(&self, state: &mut State) {
        let server = self.server().unwrap_or_default();
        let is_over = |i: &&Invite| {
            !same_server(&i.server, &server) || !(i.is_open() || self.in_use(state, &i.id))
        };
        let over: Vec<String> = state
            .invites
            .iter()
            .filter(is_over)
            .map(|i| i.id.clone())
            .collect();
        if !over.is_empty() {
            state.end(|i| over.contains(&i.id));
            self.end_access(state, &over);
            self.keep(state);
        }
    }

    /// Ends the access that lasts as long as one of the invites `over`. A session that is live
    /// keeps running; its device can't come back through another invite.
    fn end_access(&self, state: &mut State, over: &[String]) {
        for id in over {
            let ended = self.np.end_invite_access(id);
            state.devices.retain(|d| {
                let record = self.np.paired_as(&d.fingerprint);
                record.is_some_and(|name| !ended.contains(&name))
            });
        }
    }

    /// Saves a change that already holds in memory.
    fn keep(&self, state: &State) {
        if let Err(e) = self.save(state) {
            tracing::warn!(error = %e, "invites not saved");
        }
    }

    /// The host's own addresses as the invite server sees them.
    #[cfg(test)]
    pub(crate) fn seen_at(&self) -> Addrs {
        self.state().seen_at
    }

    /// Every open invite, oldest first, and each ended one a device in a session still needs.
    pub(crate) fn list(&self) -> Vec<Invite> {
        let state = self.state();
        let kept = |i: &&Invite| i.is_open() || self.in_use(&state, &i.id);
        let mut invites: Vec<Invite> = state.invites.iter().filter(kept).cloned().collect();
        let now = Instant::now();
        invites.iter_mut().for_each(|i| i.tidy(now));
        invites
    }

    /// Makes an invite at the chosen server that ends at `expires_unix`. The caller checked
    /// [`Self::unavailable`] and [`MAX_LIFETIME`]. On `Err` nothing was made.
    pub(crate) fn create(&self, expires_unix: i64, grant: Grant) -> std::io::Result<Invite> {
        let mut state = self.state();
        let id = loop {
            let id = hex::encode(rand::random::<[u8; 4]>());
            if state.invites.iter().all(|i| i.id != id) {
                break id;
            }
        };
        let invite = Invite {
            id,
            secret: rand::random(),
            token: rand::random(),
            server: self.server().unwrap_or_default(),
            created_unix: crate::clock::unix_secs(),
            expires_unix,
            grant,
            denied: Vec::new(),
            knocks: Vec::new(),
            heard: knocks::Heard::default(),
            contact: Contact::default(),
        };
        state.invites.push(invite.clone());
        if let Err(e) = self.save(&state) {
            state.invites.pop();
            return Err(e);
        }
        drop(state);
        self.changed.notify_one();
        Ok(invite)
    }

    /// Closes an invite, open or ended. A session of a device it let in goes on. `false` when
    /// there is none by that id. On `Err` it is still there.
    pub(crate) fn close(&self, id: &str) -> std::io::Result<bool> {
        let mut state = self.state();
        let state = &mut *state;
        let before = state.invites.clone();
        if !state.end(|i| i.id == id) {
            return Ok(false);
        }
        if let Err(e) = self.save(state) {
            state.invites = before;
            state.closing.pop();
            return Err(e);
        }
        self.end_access(state, &[id.to_string()]);
        self.keep(state);
        self.changed.notify_one();
        Ok(true)
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        let kept = serde_json::json!({ "invites": &state.invites, "devices": &state.devices });
        let bytes = serde_json::to_vec_pretty(&kept)?;
        pf_paths::replace_secret_file(&self.path, &bytes)?;
        SHARING_UNTIL.store(state.sharing_until(), Ordering::Relaxed);
        Ok(())
    }

    /// The link that opens the app, and the same invite as a web address.
    pub(crate) fn links(&self, invite: &Invite) -> (String, String) {
        let code = pf_invite::link_code(&invite.code());
        let invite = format!("{code}?server={}{}", invite.server, self.link_host);
        (format!("{LINK}{invite}"), format!("{WEB_PAGE}{invite}"))
    }
}

fn load(path: &std::path::Path) -> Kept {
    if crate::planted::quarantine_planted_secret(path) {
        return Kept::default();
    }
    let read = std::fs::read(path).and_then(|bytes| Ok(serde_json::from_slice(&bytes)?));
    match read {
        Ok(kept) => kept,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Kept::default(),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "invites not read");
            Kept::default()
        }
    }
}

/// The name and port of the invite server `text` names, as `host` or `host:port`. `None` for
/// anything else, an IPv6 address included: the host reaches the server over IPv4 only.
pub(crate) fn parse_server(text: &str) -> Option<(&str, u16)> {
    let text = text.trim();
    let (host, port) = match text.split_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|p| *p != 0)?),
        None => (text, DEFAULT_PORT),
    };
    let named = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b));
    named.then_some((host, port))
}

/// Whether two texts name one invite server. One that names none is no server at all.
fn same_server(a: &str, b: &str) -> bool {
    match (parse_server(a), parse_server(b)) {
        (Some((a, ap)), Some((b, bp))) => ap == bp && a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

/// `text` as a value in a link: every byte but `A-Z a-z 0-9 - . _ ~` as `%XX`. The invite page
/// takes few characters beyond these as they are and refuses the link over any other.
fn query_value(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, b| {
        match b {
            b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ if b.is_ascii_alphanumeric() => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
        out
    })
}

/// The wait before the next packet after `misses` unanswered ones: 1 s, doubled each time, never
/// longer than `every`.
fn backoff(misses: u32, every: Duration) -> Duration {
    Duration::from_secs(1 << misses.min(6)).min(every)
}

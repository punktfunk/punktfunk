//! The friend invites this host made: the file they are kept in, the link each one is sent as,
//! and ([`server`]) their registration at the invite server.
//!
//! An invite is open from its making until its end time or until it is closed. The file holds
//! each invite's secret and its registration token, which reach no log line: [`Invite`] and
//! [`Closing`] have no `Debug`.

use crate::mgmt::shared::Code;
use crate::native_pairing::Access;
use pf_invite::Addrs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

pub(crate) mod server;
#[cfg(test)]
mod tests;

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

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Invite {
    /// Names the invite in the management API. It says nothing about the secret.
    pub(crate) id: String,
    /// The link carries it, and every key of the invite derives from it.
    secret: [u8; 10],
    /// Proves to the invite server that a packet about this invite comes from its host.
    token: [u8; 16],
    pub(crate) created_unix: i64,
    pub(crate) expires_unix: i64,
    /// What a device let in through this invite gets.
    pub(crate) access: Access,
    #[serde(skip)]
    contact: Contact,
}

impl Invite {
    /// The name the invite server knows this invite by.
    fn wire_id(&self) -> [u8; 16] {
        pf_invite::seal::Keys::new(&self.secret).invite_id
    }

    pub(crate) fn state(&self) -> InviteState {
        self.contact.state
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
    wire_id: [u8; 16],
    token: [u8; 16],
    /// An Unregister is owed now.
    owed: bool,
    /// It was sent again for a new cookie, which happens once.
    renewed: bool,
    /// When the entry goes, set by the first Unregister.
    until: Option<Instant>,
}

#[derive(Default)]
struct State {
    invites: Vec<Invite>,
    closing: Vec<Closing>,
    /// The host's own addresses as the invite server sees them.
    seen_at: Addrs,
}

impl State {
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

/// The host's own part of every link it hands out.
pub(crate) struct LinkHost<'a> {
    /// SHA-256 of the host's P-256 certificate, as hex.
    pub(crate) fp: &'a str,
    /// SHA-256 of its ML-DSA-87 certificate, as hex.
    pub(crate) pq: &'a str,
    pub(crate) name: &'a str,
}

pub(crate) struct Invites {
    path: PathBuf,
    /// The invite server the operator chose, as typed; empty is none.
    server: Box<dyn Fn() -> String + Send + Sync>,
    /// Why this host never makes an invite, whatever server is chosen.
    refused: Option<Code>,
    /// `&fp=…&pq=…&name=…`, the end of every link.
    link_host: String,
    state: Mutex<State>,
    /// Wakes [`server::run`]: an invite was made or closed, or the server setting changed.
    changed: Notify,
}

impl Invites {
    /// Reads the invites kept at `path`. A file that can't be read counts as empty: the host
    /// serves its paired devices either way.
    pub(crate) fn open(
        path: PathBuf,
        server: impl Fn() -> String + Send + Sync + 'static,
        refused: Option<Code>,
        host: LinkHost,
    ) -> Self {
        let name: String = host.name.chars().take(MAX_NAME).collect();
        let link_host = format!(
            "&fp={}&pq={}&name={}",
            host.fp,
            host.pq,
            crate::mgmt::path_segment(&name)
        );
        Invites {
            state: Mutex::new(State {
                invites: load(&path),
                ..State::default()
            }),
            path,
            server: Box::new(server),
            refused,
            link_host,
            changed: Notify::new(),
        }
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

    /// Why this host makes no invite now.
    pub(crate) fn unavailable(&self) -> Option<Code> {
        self.refused.or_else(|| match self.server() {
            None => Some(Code("invite_no_server")),
            Some(server) => parse_server(&server)
                .is_none()
                .then_some(Code("invite_server_invalid")),
        })
    }

    /// The server setting changed: contact the new one.
    pub(crate) fn server_changed(&self) {
        self.changed.notify_one();
    }

    /// The host's own addresses as the invite server sees them.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the answer to a knock carries them")
    )]
    pub(crate) fn seen_at(&self) -> Addrs {
        self.state().seen_at
    }

    /// Every open invite, oldest first.
    pub(crate) fn list(&self) -> Vec<Invite> {
        let now = crate::clock::unix_secs();
        let state = self.state();
        let open = state.invites.iter().filter(|i| now < i.expires_unix);
        open.cloned().collect()
    }

    /// Makes an invite that ends at `expires_unix`. The caller checked [`Self::unavailable`] and
    /// [`MAX_LIFETIME`]. On `Err` nothing was made.
    pub(crate) fn create(&self, expires_unix: i64, access: Access) -> std::io::Result<Invite> {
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
            created_unix: crate::clock::unix_secs(),
            expires_unix,
            access,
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

    /// Closes an invite, open or ended. `false` when there is none by that id. On `Err` it is
    /// still there.
    pub(crate) fn close(&self, id: &str) -> std::io::Result<bool> {
        let mut state = self.state();
        let before = state.invites.clone();
        if !state.end(|i| i.id == id) {
            return Ok(false);
        }
        if let Err(e) = self.save(&state) {
            state.invites = before;
            state.closing.pop();
            return Err(e);
        }
        drop(state);
        self.changed.notify_one();
        Ok(true)
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(&state.invites)?;
        pf_paths::replace_secret_file(&self.path, &bytes)
    }

    /// The link that opens the app, and the same invite as a web address. `None` while no
    /// server is chosen, which a link has to name.
    pub(crate) fn links(&self, invite: &Invite) -> Option<(String, String)> {
        let server = self.server()?;
        let code = pf_invite::link_code(&invite.secret);
        let invite = format!("{code}?server={server}{}", self.link_host);
        Some((format!("{LINK}{invite}"), format!("{WEB_PAGE}{invite}")))
    }
}

fn load(path: &std::path::Path) -> Vec<Invite> {
    if crate::planted::quarantine_planted_secret(path) {
        return Vec::new();
    }
    let read = std::fs::read(path).and_then(|bytes| Ok(serde_json::from_slice(&bytes)?));
    match read {
        Ok(invites) => invites,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "invites not read");
            Vec::new()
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
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    named.then_some((host, port))
}

/// The wait before the next packet after `misses` unanswered ones: 1 s, doubled each time, never
/// longer than `every`.
fn backoff(misses: u32, every: Duration) -> Duration {
    Duration::from_secs(1 << misses.min(6)).min(every)
}

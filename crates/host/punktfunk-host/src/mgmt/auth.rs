//! Auth gate for `/api/v1`: a paired device (from anywhere) or a bearer token (loopback peers
//! only).
//!
//! Four lanes:
//! - **paired device** — [`cert_may_access`] (status reads, a few writes about its own play, and
//!   a locked profile's own view as its person, `mgmt::person`). Proven either by a client
//!   certificate over mTLS, or — for a browser, which has none — by a device token from
//!   [`super::device_auth`]. Same authority either way, because it is the same pairing.
//! - **plugin token** (bearer, loopback) — [`plugin_may_access`]: an allowlist that never holds
//!   hooks, pairing admin, host logs, store, or update.
//! - **admin token** (bearer, loopback) — everything.
//! - **person** — a session its seat host opened from a ticket only the account could sign
//!   (`mgmt::person_session`): profile scope on that seat host, and that profile's own view on
//!   the box once the seat host vouched for it.
//!
//! The tray's `tray-token` (bearer, loopback) is not a lane: it opens `/local/summary` alone.

use super::shared::*;
use crate::https::{PeerAddr, PipePlugin};
use crate::https::{PeerCertFingerprint, PeerCertKey};
use axum::extract::{FromRequestParts, Request};
use axum::http::header;
use axum::http::request::Parts;
use axum::http::Method;
use axum::middleware::Next;
use punktfunk_core::mgmt_routes::path_matches;
use sha2::{Digest, Sha256};
use std::marker::PhantomData;

/// The paired device behind this request, stamped by [`require_auth`] on the `Cert` lane.
///
/// One extension for both proofs, because everything downstream — grant masks, expiry, the
/// power check in `mgmt::actions` — asks "which paired device is this", never "how did it
/// prove itself". Reading the TLS peer certificate directly would have answered only one of
/// the two.
#[derive(Clone, Debug)]
pub(crate) struct PairedDevice(pub String);

/// Whether the paired device's call came from this machine: its transport's peer is loopback,
/// and no page server relayed it. Stamped beside [`PairedDevice`]. For a device the door
/// vouches for, it is the door's word on the call the door received ([`LOOPBACK_HEADER`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Loopback(pub bool);

/// Which plugin a request came from, when it presented that plugin's own token rather than the
/// runner's shared one. Stamped like [`PairedDevice`], for the same reason: the routes that care
/// ask "whose is this", not "how did it prove it".
///
/// Absent on the shared runner token — a loose script has no plugin identity — and the id-scoped
/// routes then let it write any id ([`OwnedId`]).
#[derive(Clone, Debug)]
pub(crate) struct PluginIdentity(pub String);

/// The `{id}` path segment of a plugin-owned resource, once the caller may write it.
///
/// One rule for every plugin-scoped write (`/plugins/{id}`, the library provider, scanner and
/// metadata routes): a plugin that proved which plugin it is may write only its own id (403).
/// The operator and the shared runner token may write any. `R` then checks the id's shape
/// (400). Both run before the body is read.
pub(crate) struct OwnedId<R>(pub String, pub PhantomData<R>);

/// The shape an [`OwnedId`] must have. `Err` is the 400's message.
pub(crate) trait IdRule {
    fn check(id: &str) -> Result<(), String>;
}

/// A library provider or metadata source ([`crate::library::validate_provider_name`]).
pub(crate) struct ProviderId;

impl IdRule for ProviderId {
    fn check(id: &str) -> Result<(), String> {
        crate::library::validate_provider_name(id)
    }
}

/// A plugin registration ([`crate::slug::plugin_id`]).
pub(crate) struct PluginId;

impl IdRule for PluginId {
    fn check(id: &str) -> Result<(), String> {
        crate::slug::plugin_id(id)
            .then_some(())
            .ok_or_else(|| "invalid plugin id (expected kebab-case `[a-z][a-z0-9-]*`, ≤64)".into())
    }
}

/// Any id: the route answers an unknown one itself.
pub(crate) struct AnyId;

impl IdRule for AnyId {
    fn check(_: &str) -> Result<(), String> {
        Ok(())
    }
}

impl<S: Send + Sync, R: IdRule> FromRequestParts<S> for OwnedId<R> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(id) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        if parts
            .extensions
            .get::<PluginIdentity>()
            .is_some_and(|who| who.0 != id)
        {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "a plugin may only write its own id",
            ));
        }
        R::check(&id).map_err(|e| api_error(StatusCode::BAD_REQUEST, &e))?;
        Ok(OwnedId(id, PhantomData))
    }
}

/// Which credential authorized this request. [`require_auth`] stamps it on every forwarded
/// request; handlers extract `Extension<AuthLane>`. A missing extension is a 500, not a
/// default — a router that forgot the middleware must fail closed.
///
/// [`plugin_may_access`] answers route reachability; this answers field authority. Some
/// payloads carry operator-privileged fields (`prep`, `launch.kind == "command"`) on routes
/// a plugin may otherwise call. See [`crate::library::privileged_field`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthLane {
    /// Operator admin bearer (loopback): everything, including privileged fields.
    Admin,
    /// Scripting-runner bearer (loopback): [`plugin_may_access`] routes, never privileged fields.
    Plugin,
    /// A paired device: the [`cert_may_access`] set. Its fingerprint is stamped as
    /// [`PairedDevice`], whichever way it was proven.
    Cert,
    /// A person on their own seat host, by a session token it opened from a ticket only their
    /// account could sign: [`super::person_session::may_reach`].
    Person,
    /// A person session on the box, which that profile's seat host vouched for, or the door
    /// vouched for to the owner's host: [`super::person_session::box_may_reach`], for the profile
    /// stamped as [`super::person::Vouched`].
    PersonVouched,
    /// Open route (`/health`), or the tray summary on the token every local account may read.
    Public,
}

impl AuthLane {
    /// Fields that become command execution as the host user: the operator's, and on a seat
    /// host its own person's, who is that user. Refused on every other lane.
    pub(crate) fn may_set_privileged_fields(self) -> bool {
        matches!(self, AuthLane::Admin | AuthLane::Person)
    }

    /// Operator's own lane (the console), as opposed to a paired client or a plugin.
    ///
    /// Narrower than [`Self::may_set_privileged_fields`], which also admits a seat host's own
    /// person, and a separate question: command execution vs. "is this the person curating the
    /// library". A read-only operator-only view (hidden titles) is not a privilege escalation;
    /// collapsing the two would leave whichever changes first answering for the other.
    pub(crate) fn is_operator(self) -> bool {
        matches!(self, AuthLane::Admin)
    }
}

/// Paired client cert (mTLS, from anywhere) or a bearer token from a loopback peer.
/// `/health` is always open; `/local/summary` takes the tray token from loopback, else the
/// lanes below. Cert: [`device_may`]. Bearer: full admin, confined to loopback because
/// the listener binds all interfaces by default. Loopback is the [`PeerAddr`] the transport
/// stamped; a request that carries none is a 500 on every route. A request a page server
/// relayed is never loopback, whatever its peer. The device lane carries that fact to its
/// handler as [`Loopback`]; the door's vouched lane carries the door's word for it instead.
pub(crate) async fn require_auth(
    State(st): State<Arc<MgmtState>>,
    mut req: Request,
    next: Next,
) -> Response {
    /// Stamp the lane so a handler can refuse privileged fields to a non-operator (see [`AuthLane`]).
    async fn forward(mut req: Request, next: Next, lane: AuthLane) -> Response {
        req.extensions_mut().insert(lane);
        next.run(req).await
    }

    /// The `Cert` lane, plus which device it is and whether it called from this machine.
    /// Handlers re-read the pairing store from this.
    async fn forward_device(mut req: Request, next: Next, fp: String, loopback: bool) -> Response {
        req.extensions_mut().insert(PairedDevice(fp));
        req.extensions_mut().insert(Loopback(loopback));
        forward(req, next, AuthLane::Cert).await
    }

    /// The plugin lane: the route allowlist, and the caller's identity when it has one.
    async fn forward_plugin(
        mut req: Request,
        next: Next,
        identity: Option<PluginIdentity>,
    ) -> Response {
        if !plugin_may_access(req.method(), req.uri().path()) {
            return api_error(
                StatusCode::FORBIDDEN,
                "this route is not authorized for the plugin token — it requires the \
                 operator's admin token",
            );
        }
        if let Some(identity) = identity {
            req.extensions_mut().insert(identity);
        }
        forward(req, next, AuthLane::Plugin).await
    }

    // Position is a credential on two lanes below. Canonical: a dual-stack bind hands a local
    // IPv4 caller over as ::ffff:127.0.0.1.
    let Some(&PeerAddr(peer)) = req.extensions().get::<PeerAddr>() else {
        tracing::error!(
            path = req.uri().path(),
            "management request has no peer address"
        );
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "request carries no peer address",
        );
    };
    // A page server on this machine reaches the host from loopback for every visitor it relays.
    let relayed = req
        .headers()
        .contains_key(punktfunk_core::provenance::CLIENT_ADDR_HEADER);
    let from_loopback = peer.ip().to_canonical().is_loopback() && !relayed;

    if req.uri().path() == "/api/v1/health" {
        return forward(req, next, AuthLane::Public).await;
    }
    // The browser plane's certificate hash. Open because a browser that has never paired has no
    // client certificate to present, and the response authorises nothing — see
    // `mgmt::webtransport` for why PAKE, not this route, is what proves the peer.
    if req.uri().path() == "/api/v1/webtransport" {
        return forward(req, next, AuthLane::Public).await;
    }
    // The device exchange itself. Unauthenticated by necessity — this is what a client calls in
    // order to authenticate — and it hands out nothing but a random nonce until a signature by a
    // paired key arrives. See `mgmt::device_auth`.
    if matches!(
        req.uri().path(),
        "/api/v1/auth/device/challenge" | "/api/v1/auth/device/token"
    ) {
        return forward(req, next, AuthLane::Public).await;
    }
    // A person ending their session on their own seat host: the session token is the proof,
    // from loopback as every bearer. Opening one takes the admin bearer below, so only the box
    // that holds this host's token redeems a ticket here.
    if req.uri().path() == "/api/v1/auth/person/session" && req.method() == Method::DELETE {
        if !from_loopback {
            return api_error(
                StatusCode::UNAUTHORIZED,
                "a person session is opened and closed from loopback only",
            );
        }
        return forward(req, next, AuthLane::Public).await;
    }
    // Tray status: the tray token from loopback. A loopback peer is nobody on a box with
    // several accounts, so position alone admits nothing. A host that minted no token (a
    // seat) serves no summary. Any other bearer falls through to its own lane: `ctl` holds
    // the admin token, a plugin its own.
    if req.uri().path() == "/api/v1/local/summary" {
        let Some(expected) = st.tray_token.as_deref() else {
            return api_error(StatusCode::NOT_FOUND, "this host serves no local summary");
        };
        if from_loopback && bearer(&req).is_some_and(|t| token_eq(t, expected)) {
            return forward(req, next, AuthLane::Public).await;
        }
    }
    // Fingerprint is attached by `serve_https` from the verified peer cert. Paired-to-stream
    // is not paired-to-administer: only [`cert_may_access`]; everything else needs the bearer.
    // The device is the record the certificate names or pins, keyed by the record's name.
    let presented = req.extensions().get::<PeerCertFingerprint>();
    let presented = presented.and_then(|p| p.0.as_deref());
    // A certificate this host refuses, paired or not, is an app too old for it. Only the HTTPS
    // listener names the key; the QUIC lane refused its certificate at the handshake.
    let key = req.extensions().get::<PeerCertKey>();
    let refused = |n: &crate::native_pairing::NativePairing| {
        presented.is_some() && key.is_some_and(|k| n.refuses_cert(k.0))
    };
    if st.native.as_ref().is_some_and(|n| refused(n)) {
        return api_error_coded(
            StatusCode::FORBIDDEN,
            "client_update_required",
            "This host no longer accepts this version of the app. Update the app, then connect again.",
        );
    }
    let device = st.native.as_ref().zip(presented);
    if let Some((n, fp)) = device.and_then(|(n, fp)| Some((n, n.device_hex(fp, None)?))) {
        // `effective`, not `is_paired`. The expiry-blind verb answers "is this device listed"
        // (the roster). Authorizing on the listing would leave a lapsed guest on this lane
        // for as long as the record sits in the store.
        if device_may(&req) && n.effective(&fp, crate::clock::unix_secs()).is_some() {
            return forward_device(req, next, fp, from_loopback).await;
        }
    }
    // A browser's device token. The same lane and the same route set as the certificate above:
    // it is the same pairing, proven with the key instead of with TLS. `effective` is re-read
    // here rather than trusted from the exchange, so unpairing a device revokes it at once
    // rather than when its token lapses.
    if let Some(token) = bearer(&req) {
        if let Some(fp) = st.device_auth.device_for(token) {
            if device_may(&req)
                && st
                    .native
                    .as_ref()
                    .is_some_and(|n| n.effective(&fp, crate::clock::unix_secs()).is_some())
            {
                return forward_device(req, next, fp, from_loopback).await;
            }
        }
    }
    // A plugin on its own pipe, from its own container: the pipe's DACL admitted it, and the
    // token at the other end carried that package. No bearer needed, none read.
    if let Some(PipePlugin(id)) = req.extensions().get::<PipePlugin>() {
        let id = id.clone();
        return forward_plugin(req, next, Some(PluginIdentity(id))).await;
    }
    // Full admin surface, so loopback only — the listener binds all interfaces so paired
    // clients can browse the library.
    if !from_loopback {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "the admin API is loopback-only — a LAN client must present a paired client certificate",
        );
    }
    // A person session on the box: the console calling for a person, with no bearer.
    if req
        .headers()
        .contains_key(super::person_session::SESSION_HEADER)
    {
        return person_session(&st, req, next).await;
    }
    // `run` always passes a token; no-token is a misconfigured caller (a test building `app`
    // directly) — deny.
    let Some(expected) = st.token.as_deref() else {
        return api_error(StatusCode::UNAUTHORIZED, "authentication required");
    };
    let presented = bearer(&req);
    match presented {
        Some(token) if token_eq(token, expected) => match vouched(&req) {
            // The door, holding this host's token, calls for a device it placed here: the
            // device's own lane, under the device's own pairing as this host holds it, and
            // loopback on the door's word alone. A person the door vouches for needs no pairing:
            // a locked owner's copy lists the owner's alone.
            Some(fp) => {
                let paired = st
                    .native
                    .as_ref()
                    .is_some_and(|n| n.effective(&fp, crate::clock::unix_secs()).is_some());
                let person = vouched_person(&st, &req);
                if (paired || person.is_some()) && device_may(&req) {
                    if let Some(person) = person {
                        req.extensions_mut().insert(person);
                    }
                    let local = req
                        .headers()
                        .get(LOOPBACK_HEADER)
                        .is_some_and(|v| v.as_bytes() == b"1");
                    forward_device(req, next, fp, local).await
                } else {
                    api_error(
                        StatusCode::UNAUTHORIZED,
                        "the vouched device is not paired here, or may not reach this route",
                    )
                }
            }
            // The door calls for a person session it checked with that profile's seat host:
            // that profile's view alone, never the operator's lane.
            None if req.headers().contains_key(super::person::VOUCH_HEADER) => {
                match vouched_session(&st, &req) {
                    Some(person) => {
                        req.extensions_mut().insert(person);
                        forward(req, next, AuthLane::PersonVouched).await
                    }
                    None => api_error(
                        StatusCode::UNAUTHORIZED,
                        "the vouched person may not reach this route here",
                    ),
                }
            }
            None => forward(req, next, AuthLane::Admin).await,
        },
        // Same loopback confinement. Checked AFTER the admin token so equal tokens
        // (operator misconfiguration) degrade to full access, never to a lockout.
        Some(token)
            if st
                .plugin_token
                .as_deref()
                .is_some_and(|pt| token_eq(token, pt)) =>
        {
            forward_plugin(req, next, None).await
        }
        // A plugin's OWN token: the same routes, plus the identity that makes them its own. A
        // person's session on their own seat host first: it costs no file read.
        Some(token) => {
            let now = std::time::Instant::now();
            if let Some(profile) = st.person.as_ref().and_then(|p| p.session(token, now)) {
                return forward_person(req, next, profile).await;
            }
            let find = |tokens: &std::collections::BTreeMap<String, String>| {
                tokens
                    .iter()
                    .find(|(_, pt)| token_eq(token, pt))
                    .map(|(id, _)| id.clone())
            };
            // The file is the truth: `plugins add` mints and `plugins remove` revokes in their
            // own process, so a hit on memory alone keeps a removed plugin's token alive. A
            // small file, read per plugin request on the loopback lane.
            if let Some(fresh) = crate::mgmt_token::read_per_plugin(&st.config_dir) {
                *st.plugin_tokens.write().unwrap_or_else(|p| p.into_inner()) = fresh;
            }
            let who = find(&st.plugin_tokens.read().unwrap_or_else(|p| p.into_inner()));
            match who {
                Some(id) => forward_plugin(req, next, Some(PluginIdentity(id))).await,
                None => api_error(
                    StatusCode::UNAUTHORIZED,
                    "missing or invalid credentials (a paired device, or a bearer token)",
                ),
            }
        }
        None => api_error(
            StatusCode::UNAUTHORIZED,
            "missing or invalid credentials (a paired device, or a bearer token)",
        ),
    }
}

/// A device the admin caller vouches for: the door, passing on a call a device made to it.
pub(crate) const VOUCH_HEADER: &str = "x-punktfunk-device";

/// `1` beside [`VOUCH_HEADER`]: the vouched device called the door from this machine. Read only
/// with this host's admin token, from loopback, for a device this host admits; ignored on every
/// other lane. The door sets it from its own [`Loopback`], never from the device's request.
pub(crate) const LOOPBACK_HEADER: &str = "x-punktfunk-loopback";

/// The vouched device's fingerprint, when the request carries one that could be a fingerprint.
fn vouched(req: &Request) -> Option<String> {
    let fp = req.headers().get(VOUCH_HEADER)?.to_str().ok()?.trim();
    (fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit())).then(|| fp.to_ascii_lowercase())
}

/// The person the door names beside a vouched device, on a person's route of a host that takes
/// its word ([`super::person::takes_vouch`]).
fn vouched_person(st: &MgmtState, req: &Request) -> Option<super::person::Vouched> {
    let id = req
        .headers()
        .get(super::person::VOUCH_HEADER)?
        .to_str()
        .ok()?;
    let takes = st
        .app
        .profiles
        .get()
        .is_some_and(|p| super::person::takes_vouch(p));
    let route = super::person::person_route(req.method().as_str(), req.uri().path());
    (takes && route && crate::library::is_profile_id(id))
        .then(|| super::person::Vouched(id.to_string()))
}

/// The person lane of this seat host, for session `profile`: its reach, and no other profile.
/// The call carries `profile` as [`super::person_session::PersonOf`].
async fn forward_person(req: Request, next: Next, profile: String) -> Response {
    use super::person_session::may_reach;
    if !may_reach(req.method(), req.uri().path()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "a person session reaches its profile's routes and this host's name and status alone",
        );
    }
    if super::person::named(req.uri()).is_some_and(|named| named != profile) {
        return api_error(
            StatusCode::FORBIDDEN,
            "a person session is for its own profile alone",
        );
    }
    let mut req = req;
    req.extensions_mut().insert(AuthLane::Person);
    req.extensions_mut()
        .insert(super::person_session::PersonOf { profile });
    next.run(req).await
}

/// A person session on the box: no bearer beside it, a route it reaches, `as` naming its
/// profile, and that profile's seat host saying the token is live there for it.
async fn person_session(st: &MgmtState, mut req: Request, next: Next) -> Response {
    use super::person_session::{box_may_reach, presented, session_ended, vouched_by_seat};
    let Some((token, profile)) = presented(req.headers()) else {
        return session_ended();
    };
    let (token, profile) = (token.to_string(), profile.to_string());
    let bare = !req.headers().contains_key(header::AUTHORIZATION);
    let named = super::person::named(req.uri());
    if !bare || !box_may_reach(req.method(), req.uri().path()) || named != Some(profile.clone()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "a person session carries no bearer, and reaches its own profile's view alone",
        );
    }
    match vouched_by_seat(st, &profile, &token).await {
        Some(profile) => {
            req.extensions_mut().insert(super::person::Vouched(profile));
            req.extensions_mut().insert(AuthLane::PersonVouched);
            next.run(req).await
        }
        None => session_ended(),
    }
}

/// The person session the door names on a call with this host's token and no device: the
/// owner's host's alone, on a route a session reaches, for the profile `as` names, never the owner.
fn vouched_session(st: &MgmtState, req: &Request) -> Option<super::person::Vouched> {
    let id = req
        .headers()
        .get(super::person::VOUCH_HEADER)?
        .to_str()
        .ok()?;
    let profiles = st.app.profiles.get()?;
    let owner = profiles.owner_id();
    let ok = super::person::takes_vouch(profiles)
        && crate::library::is_profile_id(id)
        && owner.as_deref() != Some(id)
        && super::person_session::box_may_reach(req.method(), req.uri().path())
        && super::person::named(req.uri()).as_deref() == Some(id);
    ok.then(|| super::person::Vouched(id.to_string()))
}

/// [`cert_may_access`], and a person's route only for a call that names a profile: with no `as`
/// a device isn't let in there at all.
fn device_may(req: &Request) -> bool {
    let (method, path) = (req.method(), req.uri().path());
    cert_may_access(method, path)
        && (!super::person::person_route(method.as_str(), path)
            || super::person::named(req.uri()).is_some())
}

/// The `Authorization: Bearer` value, if there is one. Every lane that takes a token reads it
/// through here so they cannot disagree about the prefix.
fn bearer(req: &Request) -> Option<&str> {
    bearer_of(req.headers())
}

/// [`bearer`] of a request's headers.
pub(crate) fn bearer_of(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}

/// Allowlist of routes the plugin token may reach. A later route is denied until classified
/// (`every_route_is_classified_for_the_plugin_and_cert_lanes` in `mgmt::tests` fails the
/// build otherwise).
///
/// Out of the list: hooks (operator commands + webhook secrets), `GET /logs` (those secrets
/// unredacted), pairing admin, UI-proxy credentials, the plugin store, the update surface,
/// and the access overview/decision routes — a plugin may ask for a folder, never grant one.
/// Library writes are in because a provider reconciles its own entries; `prep` and
/// `launch.kind == "command"` are refused in the handlers via [`AuthLane`].
///
/// Route reachability is not plugin identity: this gate cannot tell which plugin is calling, and
/// the shared runner token may write another's registration ([`OwnedId`]). That buys no command
/// — an `exec` entry resolves against the manifest of the package that declared the provider id
/// (`plugins::manifest`), not against the caller.
pub(crate) fn plugin_may_access(method: &Method, path: &str) -> bool {
    // (method, path); `{}` is exactly one segment. Grouped as the route table is.
    const ALLOWED: &[(&Method, &str)] = &[
        (&Method::GET, "/api/v1/health"),
        (&Method::GET, "/api/v1/host"),
        (&Method::GET, "/api/v1/status"),
        (&Method::GET, "/api/v1/local/summary"),
        (&Method::GET, "/api/v1/compositors"),
        (&Method::GET, "/api/v1/events"),
        // Who is on the box: id, name and picture alone, by the handler.
        (&Method::GET, "/api/v1/profiles"),
        // Rosters, read-only. DELETE is pairing admin — not listed.
        (&Method::GET, "/api/v1/clients"),
        (&Method::GET, "/api/v1/native/clients"),
        (&Method::GET, "/api/v1/gpus"),
        (&Method::PUT, "/api/v1/gpus/preference"),
        (&Method::GET, "/api/v1/host/theme"),
        (&Method::GET, "/api/v1/display/settings"),
        (&Method::PUT, "/api/v1/display/settings"),
        (&Method::GET, "/api/v1/display/state"),
        (&Method::GET, "/api/v1/display/monitors"),
        (&Method::GET, "/api/v1/display/targets"),
        (&Method::PUT, "/api/v1/display/layout"),
        (&Method::POST, "/api/v1/display/release"),
        (&Method::GET, "/api/v1/display/presets"),
        (&Method::POST, "/api/v1/display/presets"),
        (&Method::PUT, "/api/v1/display/presets/{}"),
        (&Method::DELETE, "/api/v1/display/presets/{}"),
        (&Method::GET, "/api/v1/display/clients/{}"),
        (&Method::PUT, "/api/v1/display/clients/{}"),
        (&Method::DELETE, "/api/v1/display/clients/{}"),
        (&Method::DELETE, "/api/v1/session"),
        (&Method::POST, "/api/v1/session/idr"),
        // Per-session stop/keyframe/mute ride the same lane as their host-wide forms.
        // `PUT /session/{}/access` does not: re-pointing a grant set is access
        // administration, like `PATCH /native/clients/{}`.
        (&Method::DELETE, "/api/v1/session/{}"),
        (&Method::POST, "/api/v1/session/{}/idr"),
        (&Method::PUT, "/api/v1/session/{}/audio"),
        (&Method::GET, "/api/v1/session/last"),
        (&Method::GET, "/api/v1/session/settings"),
        (&Method::PUT, "/api/v1/session/settings"),
        (&Method::POST, "/api/v1/game/end"),
        // Library reads + provider reconcile. Privileged fields refused via `AuthLane`.
        (&Method::GET, "/api/v1/library"),
        (&Method::GET, "/api/v1/library/page"),
        (&Method::GET, "/api/v1/library/art/{}/{}"),
        (&Method::GET, "/api/v1/library/scanners"),
        (&Method::PUT, "/api/v1/library/scanners/{}"),
        (&Method::POST, "/api/v1/library/custom"),
        (&Method::PUT, "/api/v1/library/custom/{}"),
        (&Method::DELETE, "/api/v1/library/custom/{}"),
        (&Method::PUT, "/api/v1/library/provider/{}"),
        (&Method::DELETE, "/api/v1/library/provider/{}"),
        // Provider liveness for its own titles — mapped through the catalog, no one else's session.
        (&Method::PUT, "/api/v1/library/provider/{}/running"),
        // Download progress for its own titles, mapped through the catalog the same way.
        (&Method::PUT, "/api/v1/library/provider/{}/downloads"),
        // An Art & Metadata source pushes its own result and reads its mode. Ordering, the
        // switches and picks are the operator's.
        (&Method::GET, "/api/v1/library/metadata"),
        (&Method::PUT, "/api/v1/library/metadata/{}"),
        (&Method::DELETE, "/api/v1/library/metadata/{}"),
        (&Method::POST, "/api/v1/stats/capture/start"),
        (&Method::POST, "/api/v1/stats/capture/stop"),
        (&Method::GET, "/api/v1/stats/capture/status"),
        (&Method::GET, "/api/v1/stats/capture/live"),
        (&Method::GET, "/api/v1/stats/recordings"),
        (&Method::GET, "/api/v1/stats/recordings/{}"),
        (&Method::DELETE, "/api/v1/stats/recordings/{}"),
        (&Method::GET, "/api/v1/plugins"),
        (&Method::POST, "/api/v1/plugins/logs"),
        // What the emulators play and where their copies are, making one ready (firmware from the
        // plugin's own state folder), its firmware status and a game's add-ons. The save routes
        // also need the operator's save grant, checked in the handler.
        (&Method::GET, "/api/v1/emulators"),
        (&Method::GET, "/api/v1/emulators/catalog"),
        (&Method::POST, "/api/v1/emulators/{}/prepare"),
        (&Method::GET, "/api/v1/emulators/{}/firmware"),
        (&Method::POST, "/api/v1/emulators/{}/content"),
        (&Method::GET, "/api/v1/emulators/{}/saves"),
        (&Method::POST, "/api/v1/emulators/{}/saves/export"),
        (&Method::POST, "/api/v1/emulators/{}/saves/import"),
        // A plugin asks for a folder and reads its own rows; deciding is admin-only, so the
        // overview and `/plugin-access/{}/decide` are deliberately absent here.
        (&Method::GET, "/api/v1/plugin-access/requests"),
        (&Method::POST, "/api/v1/plugin-access/requests"),
        // A plugin's files in its own network grants, which the host opens for it.
        (&Method::GET, "/api/v1/plugin-access/net/tree"),
        (&Method::GET, "/api/v1/plugin-access/net/file"),
        (&Method::PUT, "/api/v1/plugin-access/net/file"),
        (&Method::POST, "/api/v1/plugin-access/net/change"),
        (&Method::PUT, "/api/v1/plugins/{}"),
        (&Method::DELETE, "/api/v1/plugins/{}"),
        (&Method::GET, "/api/v1/plugins/{}/ui/attach"),
    ];
    ALLOWED
        .iter()
        .any(|(m, pat)| *m == method && path_matches(pat, path))
}

/// Allowlist a paired device may reach: [`punktfunk_core::mgmt_routes::paired_may_access`], the
/// table the browser client's page server relays by. `/health` is always open, separately.
pub(crate) fn cert_may_access(method: &Method, path: &str) -> bool {
    punktfunk_core::mgmt_routes::paired_may_access(method.as_str(), path)
}

/// Compare SHA-256 digests, not the strings — constant-time in the secret without a ct-eq
/// dependency.
pub(crate) fn token_eq(presented: &str, expected: &str) -> bool {
    Sha256::digest(presented.as_bytes()) == Sha256::digest(expected.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `GET /logs` is the `/hooks` carve-out's back door: webhook URLs (the bearer for those
    /// sinks) and spawned command lines, unredacted. A plugin only needs the other direction.
    #[test]
    fn the_plugin_lane_writes_logs_but_never_reads_them() {
        assert!(!plugin_may_access(&Method::GET, "/api/v1/logs"));
        assert!(plugin_may_access(&Method::POST, "/api/v1/plugins/logs"));
    }
}

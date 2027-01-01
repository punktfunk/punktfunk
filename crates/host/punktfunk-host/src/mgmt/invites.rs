//! `/invites` — the friend invites this host made: list them with their links and the devices
//! that ask to join, make one, close one, let a device in or turn it away. A seat's host makes
//! none. The box's host calls `/invites/path` there before it sends an invited device over.

use super::native::{access_level, reject_lone_until_disconnect, reject_reserved};
use super::shared::*;
use crate::invites::knocks::Knocker;
use crate::invites::{
    Grant, Invite, InviteState, Invites, DEFAULT_LIFETIME, MAX_LIFETIME, PUNKTFUNK_SERVER,
};
use crate::native_pairing::PairedClient;
use std::net::SocketAddrV4;

#[derive(Serialize, ToSchema)]
pub(crate) struct InviteList {
    /// The invite server the operator chose, as `host` or `host:port`. `null`: none, and the
    /// host contacts no server.
    server: Option<String>,
    /// Punktfunk's own invite server, to offer while none is chosen.
    #[schema(example = "invite.punktfunk.unom.io")]
    punktfunk_server: String,
    /// Why this host makes no invite now. `null`: it does.
    unavailable: Option<ApiError>,
    /// Every open invite, oldest first.
    invites: Vec<InviteInfo>,
}

/// One open invite. Its links are as good as a key: whoever has one can ask to be let in.
#[derive(Serialize, ToSchema)]
pub(crate) struct InviteInfo {
    #[schema(example = "5f0c9a1e")]
    id: String,
    /// Opens the Punktfunk app.
    link: String,
    /// The same invite as a web page, for a friend without the app.
    web_link: String,
    created_unix: i64,
    /// The end, in host wall-clock unix seconds.
    expires_unix: i64,
    /// How the invite stands with the invite server.
    state: InviteState,
    /// The `GRANT_*` mask a device let in through it gets.
    grants: u32,
    /// The mask's name: `full`, `controller`, `view` or `custom`.
    access_level: String,
    /// How long that device keeps its access, in seconds from when it is let in. `null`: no
    /// such limit.
    access_secs: Option<u64>,
    /// The device's access also ends once it disconnects.
    until_disconnect: bool,
    /// The device's access lasts as long as the invite.
    until_invite_ends: bool,
    /// The device joins the stream that is live. While none is, it gets a screen of its own, and
    /// the host's monitors stay on.
    shares_screen: bool,
    /// The devices that ask to be let in, oldest first.
    knocks: Vec<InviteKnock>,
    /// The devices that came through this invite and still have access.
    devices: Vec<InviteDevice>,
}

/// A device that asks to be let in through an invite. Its name and platform are its own claims.
#[derive(Serialize, ToSchema)]
pub(crate) struct InviteKnock {
    /// The host's name for this request. It stays while the device keeps knocking.
    #[schema(example = "9b2c4d5e6f708192a3b4c5d6e7f80910")]
    id: String,
    name: String,
    #[schema(example = "ios")]
    platform: String,
    /// The code the device shows its user. Approve only after your friend reads out the same.
    #[schema(example = "4F2A 91C3 07BE D512")]
    code: String,
    state: KnockState,
    /// The `GRANT_*` mask it has once you approve: the invite's, or its own when it was paired by
    /// hand.
    grants: u32,
    /// Whether it then shares your screen, by the same rule.
    shares_screen: bool,
    /// When it first knocked, in host unix seconds.
    first_unix: i64,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum KnockState {
    /// The device waits for your answer.
    Waiting,
    /// You let the device in, and it is connecting.
    Approved,
}

/// A device an invite let in.
#[derive(Serialize, ToSchema)]
pub(crate) struct InviteDevice {
    name: String,
    /// The device's name in the native clients list.
    fingerprint: String,
    /// The code of the certificate the device proved.
    code: String,
    /// When it was let in, in host unix seconds.
    admitted_unix: i64,
    /// It is in a session now, on this host or on a seat of its box.
    connected: bool,
}

/// How long the invite is open and what it gives. An empty body gives a controller only, for as
/// long as the invite, and shares the operator's stream.
#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateInvite {
    /// Seconds until the invite ends. Default 86400, a day; 604800, seven days, at most.
    #[schema(example = 86400, minimum = 1, maximum = 604800)]
    lifetime_secs: Option<i64>,
    /// Grant mask for each device let in. Default: a controller only. Reserved bits are refused
    /// (400).
    grants: Option<u32>,
    /// Seconds a device keeps its access, counted from when it is let in.
    expires_in_secs: Option<u64>,
    /// End a device's access once it disconnects. Needs `grants` or `expires_in_secs`.
    until_disconnect: Option<bool>,
    /// End a device's access with the invite. Default: true, unless `expires_in_secs` or
    /// `until_disconnect` ends it, and refused (400) beside those. `false` with neither is access
    /// without an end.
    until_invite_ends: Option<bool>,
    /// A device let in joins the stream that is live. While none is, it gets a screen of its own,
    /// and the host's monitors stay on. Default: true. Saved as the device's display settings when
    /// it is let in, unless it has some. `false` saves none: the host's own settings apply.
    shares_screen: Option<bool>,
}

/// The invited device the box's host is about to send to this seat, and the invite server to ask.
#[derive(Deserialize, ToSchema)]
pub(crate) struct OpenInvitePath {
    /// The invite server's IPv4 address and port.
    #[schema(example = "203.0.113.9:9770")]
    server: String,
    /// The IPv4 address and port the device's connection to the box's host comes from.
    #[schema(example = "198.51.100.20:40112")]
    device: String,
    /// The punch tag of the device's knock: 16 hex characters.
    #[schema(example = "0011223344556677")]
    tag: String,
}

impl OpenInvitePath {
    fn read(&self) -> Option<(SocketAddrV4, SocketAddrV4, [u8; 8])> {
        let mut tag = [0; 8];
        hex::decode_to_slice(&self.tag, &mut tag).ok()?;
        Some((self.server.parse().ok()?, self.device.parse().ok()?, tag))
    }
}

/// The path a seat's host opened for an invited device.
#[derive(Serialize, ToSchema)]
pub(crate) struct InvitePath {
    /// The IPv4 address and port the invite server sees this host's stream socket at. The device
    /// connects there.
    #[schema(example = "192.0.2.14:9779")]
    addr: String,
}

/// The client label of every live session: this host's and every seat's.
async fn live_clients(st: &MgmtState) -> Vec<String> {
    let own = crate::session_status::snapshot().into_iter();
    let seats = st.seats_snapshot().await;
    let rows = (seats.statuses.values()).filter_map(|status| status["sessions"].as_array());
    let theirs = rows
        .flatten()
        .filter_map(|row| row["client"].as_str().map(str::to_string));
    own.map(|s| s.client).chain(theirs).collect()
}

/// `invite` as the routes list it, with the `live` sessions' clients ([`live_clients`]).
fn info(invites: &Invites, invite: &Invite, live: &[String]) -> InviteInfo {
    let (link, web_link) = invites.links(invite);
    let devices = invites.devices(&invite.id).into_iter();
    let knock = |k: &Knocker| {
        let (grants, shares_screen) = invites.terms(invite, k);
        InviteKnock {
            id: k.id(),
            name: k.name.clone(),
            platform: k.platform.clone(),
            code: k.code(),
            state: match k.approved() {
                true => KnockState::Approved,
                false => KnockState::Waiting,
            },
            grants,
            shares_screen,
            first_unix: k.first_unix,
        }
    };
    let device = |(record, code, admitted_unix): (PairedClient, String, i64)| InviteDevice {
        connected: (live.iter())
            .any(|client| crate::session_status::is_client(client, &record.fingerprint)),
        name: record.name,
        fingerprint: record.fingerprint,
        code,
        admitted_unix,
    };
    InviteInfo {
        id: invite.id.clone(),
        link,
        web_link,
        created_unix: invite.created_unix,
        expires_unix: invite.expires_unix,
        state: invite.state(),
        grants: invite.grant.grants,
        access_level: access_level(Some(invite.grant.grants)).into(),
        access_secs: invite.grant.secs,
        until_disconnect: invite.grant.until_disconnect,
        until_invite_ends: invite.grant.with_invite,
        shares_screen: invite.grant.shares_screen,
        knocks: invite.asking().map(knock).collect(),
        devices: devices.map(device).collect(),
    }
}

/// The answer of a host whose `serve` opened no invite store.
fn no_store() -> Response {
    api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "this host keeps no invites",
    )
}

/// List the friend invites
///
/// The chosen invite server, whether this host makes invites, and every open one with its links.
#[utoipa::path(
    get,
    path = "/invites",
    tag = "invites",
    operation_id = "listInvites",
    responses(
        (status = OK, description = "The open invites", body = InviteList),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
    )
)]
pub(crate) async fn list_invites(State(st): State<Arc<MgmtState>>) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    let live = live_clients(&st).await;
    Json(InviteList {
        server: invites.server(),
        punktfunk_server: PUNKTFUNK_SERVER.into(),
        unavailable: invites.unavailable().map(|code| ApiError::coded(code.0)),
        invites: invites
            .list()
            .iter()
            .map(|i| info(invites, i, &live))
            .collect(),
    })
    .into_response()
}

/// Make a friend invite
///
/// The host registers it at the invite server at once. Refused while no server is chosen, while
/// the host lets devices in without pairing, and on a seat's host.
#[utoipa::path(
    post,
    path = "/invites",
    tag = "invites",
    operation_id = "createInvite",
    request_body = CreateInvite,
    responses(
        (status = CREATED, description = "The invite, with its links", body = InviteInfo),
        (status = BAD_REQUEST, description = "A lifetime or an access the host does not take", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = CONFLICT, description = "This host makes no invite now; `code` says why", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The invites file could not be written", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
    )
)]
pub(crate) async fn create_invite(
    State(st): State<Arc<MgmtState>>,
    ApiJson(req): ApiJson<CreateInvite>,
) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    let lifetime = req.lifetime_secs.unwrap_or(DEFAULT_LIFETIME);
    if !(1..=MAX_LIFETIME).contains(&lifetime) {
        return api_error(
            StatusCode::BAD_REQUEST,
            &format!("lifetime_secs must be between 1 and {MAX_LIFETIME}"),
        );
    }
    if let Some(r) = req.grants.and_then(reject_reserved).or_else(|| {
        reject_lone_until_disconnect(req.grants, req.expires_in_secs, req.until_disconnect)
    }) {
        return r;
    }
    let until_disconnect = req.until_disconnect.unwrap_or(false);
    let ends_itself = req.expires_in_secs.is_some() || until_disconnect;
    if ends_itself && req.until_invite_ends == Some(true) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "until_invite_ends does not go with expires_in_secs or until_disconnect",
        );
    }
    if let Some(code) = invites.unavailable() {
        return api_error_coded(StatusCode::CONFLICT, code.0);
    }
    let expires_unix = crate::clock::unix_secs() + lifetime;
    let grant = Grant {
        grants: req.grants.unwrap_or(Grant::DEFAULT.grants),
        secs: req.expires_in_secs,
        until_disconnect,
        with_invite: req.until_invite_ends.unwrap_or(!ends_itself),
        shares_screen: req.shares_screen.unwrap_or(true),
    };
    match invites.create(expires_unix, grant) {
        Ok(invite) => {
            tracing::info!(id = %invite.id, lifetime, "management API: friend invite made");
            (StatusCode::CREATED, Json(info(invites, &invite, &[]))).into_response()
        }
        Err(e) => api_error_logged(StatusCode::INTERNAL_SERVER_ERROR, "invites_not_saved", &e),
    }
}

/// Close a friend invite
///
/// Its link stops working at once, the invite server forgets it, and no device comes back through
/// it. A session goes on. Access that lasts as long as the invite ends with that session.
#[utoipa::path(
    delete,
    path = "/invites/{id}",
    tag = "invites",
    operation_id = "closeInvite",
    params(("id" = String, Path, description = "The invite's `id`")),
    responses(
        (status = NO_CONTENT, description = "Closed"),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No open invite has this id", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The invites file could not be written", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
    )
)]
pub(crate) async fn close_invite(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    match invites.close(&id) {
        Ok(true) => {
            tracing::info!(id = %id, "management API: friend invite closed");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => api_error(StatusCode::NOT_FOUND, "no open invite has this id"),
        Err(e) => api_error_logged(StatusCode::INTERNAL_SERVER_ERROR, "invites_not_saved", &e),
    }
}

/// Let a device in through its invite
///
/// The device gets the access the invite gives, once it proves the certificate its code names.
/// It has ten minutes to connect.
#[utoipa::path(
    post,
    path = "/invites/{id}/knocks/{knock}/approve",
    tag = "invites",
    operation_id = "approveInviteKnock",
    params(
        ("id" = String, Path, description = "The invite's `id`"),
        ("knock" = String, Path, description = "The knock's `id`"),
    ),
    responses(
        (status = NO_CONTENT, description = "Approved"),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No such device asks any more", body = ApiError),
        (status = CONFLICT, description = "This host takes no part in invites now; `code` says why", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
    )
)]
pub(crate) async fn approve_knock(
    State(st): State<Arc<MgmtState>>,
    Path((id, knock)): Path<(String, String)>,
) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    if let Some(code) = invites.unavailable() {
        return api_error_coded(StatusCode::CONFLICT, code.0);
    }
    if !invites.approve(&id, &knock) {
        return api_error_coded(StatusCode::NOT_FOUND, "invite_knock_gone");
    }
    tracing::info!(id = %id, knock = %knock, "management API: invited device approved");
    StatusCode::NO_CONTENT.into_response()
}

/// Turn a device away from its invite
///
/// It can't ask again through this invite.
#[utoipa::path(
    post,
    path = "/invites/{id}/knocks/{knock}/deny",
    tag = "invites",
    operation_id = "denyInviteKnock",
    params(
        ("id" = String, Path, description = "The invite's `id`"),
        ("knock" = String, Path, description = "The knock's `id`"),
    ),
    responses(
        (status = NO_CONTENT, description = "Turned away"),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No such device asks any more", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "The invites file could not be written", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
    )
)]
pub(crate) async fn deny_knock(
    State(st): State<Arc<MgmtState>>,
    Path((id, knock)): Path<(String, String)>,
) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    match invites.deny(&id, &knock) {
        Ok(true) => {
            tracing::info!(id = %id, knock = %knock, "management API: invited device denied");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => api_error_coded(StatusCode::NOT_FOUND, "invite_knock_gone"),
        Err(e) => api_error_logged(StatusCode::INTERNAL_SERVER_ERROR, "invites_not_saved", &e),
    }
}

/// Open the path of an invited device to this seat
///
/// The box's host asks it of a seat's host before it sends the device there. The seat's host
/// punches to the device for five seconds and answers with its own public address.
#[utoipa::path(
    post,
    path = "/invites/path",
    tag = "invites",
    operation_id = "openInvitePath",
    request_body = OpenInvitePath,
    responses(
        (status = OK, description = "Where the device reaches this seat", body = InvitePath),
        (status = BAD_REQUEST, description = "An address that is no IPv4 address with a port, or a tag that is not 16 hex characters", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = CONFLICT, description = "This host is no seat's host", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "This host keeps no invites", body = ApiError),
        (status = GATEWAY_TIMEOUT, description = "The invite server didn't answer within two seconds, or eight other devices are punched to already", body = ApiError),
    )
)]
pub(crate) async fn open_invite_path(
    State(st): State<Arc<MgmtState>>,
    ApiJson(req): ApiJson<OpenInvitePath>,
) -> Response {
    let Some(invites) = st.app.invites.get() else {
        return no_store();
    };
    open_path(pf_paths::seat::role().is_seat_host(), invites, &req).await
}

#[cfg(test)]
impl Invites {
    /// What a seat's host with these invites answers to the posted `body`, for tests outside the
    /// management API: the JSON of its `200`, `None` for any other answer.
    pub(crate) async fn answer_path(&self, body: &[u8]) -> Option<serde_json::Value> {
        let req: OpenInvitePath = serde_json::from_slice(body).expect("a body the route reads");
        let answer = open_path(true, self, &req).await;
        let ok = answer.status() == StatusCode::OK;
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        ok.then(|| serde_json::from_slice(&body.unwrap()).unwrap())
    }
}

/// [`open_invite_path`] on a host that is a seat's host or not.
pub(crate) async fn open_path(
    seat_host: bool,
    invites: &Invites,
    req: &OpenInvitePath,
) -> Response {
    if !seat_host {
        return api_error_coded(StatusCode::CONFLICT, "invite_path_not_seat");
    }
    let Some((server, device, tag)) = req.read() else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "server and device must be IPv4 addresses with a port, tag 16 hex characters",
        );
    };
    match invites.open_path(server, device, tag).await {
        Some(addr) => {
            tracing::info!(%device, %addr, "management API: path opened for an invited device");
            let addr = addr.to_string();
            Json(InvitePath { addr }).into_response()
        }
        None => api_error_coded(StatusCode::GATEWAY_TIMEOUT, "invite_path_no_answer"),
    }
}

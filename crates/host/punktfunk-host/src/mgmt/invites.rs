//! `/invites` — the friend invites this host made: list them with their links, make one, close
//! one. An invite opens this host's own desktop, so a box with seats makes none.

use super::native::{access_level, chosen_access, reject_lone_until_disconnect, reject_reserved};
use super::shared::*;
use crate::invites::{
    Invite, InviteState, Invites, DEFAULT_LIFETIME, MAX_LIFETIME, PUNKTFUNK_SERVER,
};
use crate::native_pairing::Access;
use punktfunk_core::quic::GRANT_PRESET_CONTROLLER_ONLY;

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
    /// Opens the Punktfunk app. `null` while no invite server is chosen.
    link: Option<String>,
    /// The same invite as a web page, for a friend without the app.
    web_link: Option<String>,
    created_unix: i64,
    /// The end, in host wall-clock unix seconds.
    expires_unix: i64,
    /// How the invite stands with the invite server.
    state: InviteState,
    /// The `GRANT_*` mask a device let in through it gets.
    grants: u32,
    /// The mask's name: `full`, `controller`, `view` or `custom`.
    access_level: String,
    /// When that device's access ends, in host unix seconds. `null`: it stays.
    access_expires_unix: Option<i64>,
    /// The device's access also ends once it disconnects.
    until_disconnect: bool,
}

/// How long the invite is open and what it gives. With no access field a device gets a
/// controller only, until the invite ends.
#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateInvite {
    /// Seconds until the invite ends. Default 86400, a day; 604800, seven days, at most.
    #[schema(example = 86400, minimum = 1, maximum = 604800)]
    lifetime_secs: Option<i64>,
    /// Grant mask for each device let in. Reserved bits are refused (400).
    grants: Option<u32>,
    /// Seconds from now until the access of those devices ends. Omit it beside `grants` for
    /// access that stays.
    expires_in_secs: Option<u64>,
    /// End a device's access once it disconnects. Needs `grants` or `expires_in_secs`.
    until_disconnect: Option<bool>,
}

fn info(invites: &Invites, invite: &Invite) -> InviteInfo {
    let (link, web_link) = invites.links(invite).unzip();
    InviteInfo {
        id: invite.id.clone(),
        link,
        web_link,
        created_unix: invite.created_unix,
        expires_unix: invite.expires_unix,
        state: invite.state(),
        grants: invite.access.grants,
        access_level: access_level(Some(invite.access.grants)).into(),
        access_expires_unix: invite.access.expires_unix,
        until_disconnect: invite.access.until_disconnect,
    }
}

/// The answer of a host whose `serve` opened no invite store.
fn no_store() -> Response {
    api_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "this host keeps no invites",
    )
}

/// Why this host makes no invite now. Seats can turn on while it runs, so they are asked here.
async fn unavailable(st: &MgmtState, invites: &Invites) -> Option<Code> {
    if st.door.is_some() || super::settings::seats_on().await.full {
        return Some(Code("invite_seats"));
    }
    invites.unavailable()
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
    let unavailable = unavailable(&st, invites).await;
    Json(InviteList {
        server: invites.server(),
        punktfunk_server: PUNKTFUNK_SERVER.into(),
        unavailable: unavailable.map(|code| ApiError::coded(code.0)),
        invites: invites.list().iter().map(|i| info(invites, i)).collect(),
    })
    .into_response()
}

/// Make a friend invite
///
/// The host registers it at the invite server at once. Refused while no server is chosen, while
/// the host lets devices in without pairing, and on a box with seats.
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
    if let Some(code) = unavailable(&st, invites).await {
        return api_error_coded(StatusCode::CONFLICT, code.0);
    }
    let expires_unix = crate::clock::unix_secs() + lifetime;
    let access = chosen_access(req.grants, req.expires_in_secs, req.until_disconnect);
    let access = access.unwrap_or(Access {
        grants: GRANT_PRESET_CONTROLLER_ONLY,
        expires_unix: Some(expires_unix),
        until_disconnect: false,
    });
    match invites.create(expires_unix, access) {
        Ok(invite) => {
            tracing::info!(id = %invite.id, lifetime, "management API: friend invite made");
            (StatusCode::CREATED, Json(info(invites, &invite))).into_response()
        }
        Err(e) => api_error_logged(StatusCode::INTERNAL_SERVER_ERROR, "invites_not_saved", &e),
    }
}

/// Close a friend invite
///
/// Its link stops working at once, and the invite server forgets it. A device it let in keeps
/// its access.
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

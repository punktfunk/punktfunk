//! HTTP handlers for the game catalog, source toggles, provider reconcile, and box-art proxy.
//!
//! Domain logic lives in [`crate::library`] and [`crate::runstate`]; this is the `/api/v1/library`
//! surface. Lanes split on [`super::auth::AuthLane`]:
//! - **admin** — custom CRUD, hide/unhide, scanner toggles, game overrides, and operator-only
//!   launch fields (`command`, `prep`).
//! - **plugin** — reconcile and liveness report for the store it publishes; privileged fields
//!   403, unservable local art is stripped rather than refusing the set.
//! - **paired cert** — `GET /library` (hidden titles filtered, `command` values cleared) and
//!   the art proxy.
//!
//! `?as=<profile id>` names the profile a read or write is for ([`AsProfile`]); a contract seat
//! plays only its own. Pin: `mgmt::tests` lane matrix, `mgmt::tests::profile_view` and
//! `crate::library` art/privilege tests.

use super::auth::{AnyId, AuthLane, OwnedId, PluginIdentity, ProviderId};
use super::shared::*;
use crate::library::sort_key;
use axum::extract::Request;
use axum::http::{header, Method};
use axum::middleware::Next;
use axum::Extension;
use punktfunk_core::age_rating::AgeRating;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The most bytes of a plugin's whole set in one request, its library or its metadata: tens of
/// thousands of titles with their descriptions, at one or two KiB each.
pub(super) const PLUGIN_SET_MAX: usize = 64 * 1024 * 1024;

/// A seat host reading the box's library ([`pf_paths::seat::box_library_dir`], `box_library`)
/// changes none of it: every write under `/api/v1/library` answers 409, but the custom-entry
/// writes, which land in its own titles ([`crate::library::keeps_own_titles`]), and its own
/// plugins' provider writes ([`crate::library::keeps_provider_rows`]). The box host is
/// the library's one writer. A download report passes: it changes no library, and the box sends
/// it for a launch that waits here. On a person's own account only that person's lane writes
/// custom entries, and every other lane is told so where `person_lane` is open.
pub(super) async fn box_library_is_read_only(
    box_library: bool,
    person_lane: bool,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    let library = path == "/api/v1/library" || path.starts_with("/api/v1/library/");
    let custom = path == "/api/v1/library/custom" || path.starts_with("/api/v1/library/custom/");
    let write = !matches!(*req.method(), Method::GET | Method::HEAD);
    let person = req.extensions().get::<AuthLane>() == Some(&AuthLane::Person);
    if custom && write && pf_paths::seat::own_account() && !person {
        let said = if person_lane {
            Code("library_own_account_person")
        } else {
            Code("library_own_account")
        };
        return api_error_coded(StatusCode::FORBIDDEN, said.0);
    }
    let provider = path.starts_with("/api/v1/library/provider/");
    let own = (custom && crate::library::keeps_own_titles())
        || (provider && crate::library::keeps_provider_rows())
        || (provider && path.ends_with("/downloads"));
    if box_library && library && write && !own {
        return seat_library_read_only();
    }
    next.run(req).await
}

/// The 409 a seat host answers a write to the box's library with.
fn seat_library_read_only() -> Response {
    api_error_coded(StatusCode::CONFLICT, "seat_library_read_only")
}

/// Refuse a custom-entry write that carries an operator-privileged field on a lane that may
/// not set one, or local art the proxy would not serve.
///
/// Single-entry writes only. Provider reconcile uses [`check_privileged_fields`] and
/// [`crate::library::sanitize_art_paths`]: one bad cover must not drop the whole store.
/// Route reachability is a different question — `PUT /library/provider/{p}` is a plugin
/// route, but `prep` / a non-host-resolved `launch.kind` are operator-only.
///
/// Returns `Some((reason, response))` to send, `None` to proceed. Not `Result`: the
/// "error" is the response, and a 128-byte `Response` in `Err` trips
/// `clippy::result_large_err`. `reason` is the log line so a 403 (privileged field) and a
/// 400 (unservable art) are not both logged as an auth failure.
fn check_entry_fields(
    lane: AuthLane,
    art: &crate::library::Artwork,
    launch: Option<&crate::library::LaunchSpec>,
    prep: &[crate::hooks::PrepCmd],
    icon: Option<&str>,
) -> Option<(String, Response)> {
    check_privileged_fields(lane, launch, prep, icon).or_else(|| {
        crate::library::validate_art_paths(art)
            .err()
            .map(|e| (e.clone(), api_error(StatusCode::BAD_REQUEST, &e)))
    })
}

/// Authority half of [`check_entry_fields`]: privileged field this lane may not set (403),
/// or an unrepresentable icon token (400).
///
/// Provider reconcile uses this and sanitizes unservable covers instead of 400-ing the
/// payload. See [`crate::library::sanitize_art_paths`].
fn check_privileged_fields(
    lane: AuthLane,
    launch: Option<&crate::library::LaunchSpec>,
    prep: &[crate::hooks::PrepCmd],
    icon: Option<&str>,
) -> Option<(String, Response)> {
    if !lane.may_set_privileged_fields() {
        if let Some(field) = crate::library::privileged_field(launch, prep) {
            return Some((
                format!("payload carries `{field}`, which this lane may not set"),
                api_error(
                    StatusCode::FORBIDDEN,
                    &format!(
                        "`{field}` can become a command the host runs as the host user, so it may \
                         only be set with the operator's admin token — a plugin may publish entries \
                         with any host-resolved launch kind (steam_appid, steam_ui, launcher_ui, \
                         epic, gog, aumid, xbox, lutris_id, heroic, playnite, uplay, amazon, \
                         battlenet, ea, rockstar) or `plugin` instead"
                    ),
                ),
            ));
        }
    }
    // Shape, every lane: an icon token names no host resource, so an operator token cannot
    // unlock it. Clients interpolate the value; refuse unrepresentable slugs here
    // (`crate::library::validate_icon`).
    if let Err(e) = crate::library::validate_icon(icon) {
        return Some((e.clone(), api_error(StatusCode::BAD_REQUEST, &e)));
    }
    None
}

/// `?as=<profile id>`: the profile a library call is for. Absent or empty: this host's own view.
/// A write that names one changes that profile's own layer: the admin lane's, and on a
/// [`punktfunk_core::mgmt_routes::PERSON`] route a device that is that profile's person
/// ([`super::person::check`]) or that profile's person session
/// ([`super::person::session_refusal`]).
/// Any other write that names one, and every other device write, is 403. A paired device reads
/// only a profile it opens with nothing asked ([`crate::profiles::Profiles::opens`]), and the
/// plugin lane reads none; any other reads as one this host doesn't hold.
#[derive(Deserialize)]
pub(crate) struct AsProfile {
    #[serde(rename = "as")]
    profile: Option<String>,
    /// The asking device on the cert lane, `""` when none was stamped.
    #[serde(skip)]
    device: Option<String>,
    /// A person session the box took the seat host's word for.
    #[serde(skip)]
    person: bool,
}

impl axum::extract::FromRequestParts<Arc<MgmtState>> for AsProfile {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        st: &Arc<MgmtState>,
    ) -> Result<Self, Response> {
        let Query(mut who) = Query::<Self>::from_request_parts(parts, st)
            .await
            .map_err(IntoResponse::into_response)?;
        let names = who.profile.as_deref().is_some_and(|p| !p.is_empty());
        let lane = parts.extensions.get::<AuthLane>().copied();
        if lane == Some(AuthLane::Cert) {
            let device = parts.extensions.get::<super::auth::PairedDevice>();
            who.device = Some(device.map(|d| d.0.clone()).unwrap_or_default());
        }
        who.person = lane == Some(AuthLane::PersonVouched);
        let reads = matches!(parts.method, Method::GET | Method::HEAD);
        if reads && names && lane == Some(AuthLane::Plugin) {
            return Err(profile_unknown());
        }
        if lane == Some(AuthLane::Admin) || reads {
            return Ok(who);
        }
        if who.person {
            let vouched = parts.extensions.get::<super::person::Vouched>();
            let vouched = vouched.map(|v| v.0.as_str());
            return match super::person::session_refusal(st, who.profile.as_deref(), vouched) {
                Some(refused) => Err(refused),
                None => Ok(who),
            };
        }
        // Nested routes see their path without `/api/v1`; the table spells it whole.
        let original = parts.extensions.get::<axum::extract::OriginalUri>();
        let path = original.map_or(parts.uri.path(), |u| u.0.path());
        if lane == Some(AuthLane::Cert) && super::person::person_route(parts.method.as_str(), path)
        {
            let vouched = parts.extensions.get::<super::person::Vouched>();
            let fp = who.device.as_deref().unwrap_or_default();
            let vouched = vouched.map(|v| v.0.as_str());
            super::person::check(st, who.profile.as_deref(), fp, vouched).await?;
            return Ok(who);
        }
        if names || lane == Some(AuthLane::Cert) {
            return Err(api_error_coded(
                StatusCode::FORBIDDEN,
                "profile_layer_console_only",
            ));
        }
        Ok(who)
    }
}

/// The 404 for a profile id this host doesn't hold, or one the asker may not see.
pub(super) fn profile_unknown() -> Response {
    api_error_coded(StatusCode::NOT_FOUND, "profile_unknown")
}

/// Where the profile a call names plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Whose {
    /// No profile named, or a contract seat, which plays only its own.
    Here,
    /// The owner: the box's own session, whose layer is the box's.
    Owner,
    /// A seat's host of its own, on a person's own account when `own_account`.
    Seat { own_account: bool },
    /// The owner's host: a profile that shares the owner's desktop, or takes turns at it.
    Shares,
}

/// The view a call reads or writes, and the profile whose play stats ride as `stats.mine`.
pub(crate) struct Scoped {
    pub(crate) view: crate::library::View,
    pub(crate) whose: Whose,
    mine: Option<String>,
}

/// The 404 for a device's or a person session's write that `adds` an entry for a title or a
/// source the profile's library doesn't list, by `listed`: what they write stays bounded by the
/// library. Taking an entry away needs none.
fn unlisted(who: &AsProfile, adds: bool, listed: impl FnOnce() -> bool) -> Option<Response> {
    let bounded = who.device.is_some() || who.person;
    let refused = adds && bounded && !listed();
    refused.then(|| {
        api_error(
            StatusCode::NOT_FOUND,
            "this profile's library lists no such title or source",
        )
    })
}

impl AsProfile {
    /// The view this call is for. A profile the box doesn't hold, an id that is no minted one,
    /// and one the asking device may not open are 404 before it touches a path.
    pub(crate) async fn scope(&self, st: &MgmtState) -> Result<Scoped, Response> {
        use crate::library::{Reach, View};
        let landed = self.limited_default(st);
        let named = self.profile.as_deref().filter(|p| !p.is_empty());
        let Some(id) = named.or(landed.as_deref()) else {
            return Ok(Scoped {
                view: View::here(),
                whose: Whose::Here,
                mine: None,
            });
        };
        let opens = |store: &crate::profiles::Profiles| match self.device.as_deref() {
            Some(fp) if named.is_some() => store.opens(id, Some(fp)) == crate::profiles::Opens::Yes,
            _ => true,
        };
        let found = st
            .app
            .profiles
            .get()
            .filter(|_| crate::library::is_profile_id(id))
            .filter(|store| opens(store))
            .and_then(|store| Some((store.get(id)?, store.owner_id())));
        let Some((profile, owner)) = found else {
            return Err(profile_unknown());
        };
        // A landed profile may be locked: its limit narrows the library, its play stays its own.
        let mine = named.map(str::to_string);
        let (whose, reach) = if pf_paths::seat::role().follows_contract() {
            (Whose::Here, Reach::here())
        } else if owner.as_deref() == Some(id) {
            (Whose::Owner, Reach::default())
        } else if let crate::profiles::OsAccount::Seat { seat: Some(seat) } = profile.os_account {
            let own_account = on_own_account(seat.clone()).await?;
            (Whose::Seat { own_account }, Reach::seat(own_account, &seat))
        } else {
            (Whose::Shares, Reach::default())
        };
        let view = match whose {
            Whose::Here => View::here(),
            _ => View::of(id, whose == Whose::Owner, reach),
        };
        Ok(Scoped { view, whose, mine })
    }
}

impl AsProfile {
    /// The profile a device that names none lands in, when that profile has an age limit: the
    /// device then reads that library, not the box's whole one.
    fn limited_default(&self, st: &MgmtState) -> Option<String> {
        if self.profile.as_deref().is_some_and(|p| !p.is_empty()) {
            return None;
        }
        let fp = self.device.as_deref()?;
        let lands = st.app.profiles.get()?.pick(Some(fp), None).ok()?;
        let view = crate::library::View::session(&lands);
        let limited = crate::library::AgeLimit::load(&view).limit.is_some();
        limited.then_some(lands.id)
    }

    /// The asking device is the person of the profile this call names ([`super::person::check`]).
    async fn person(&self, st: &MgmtState) -> bool {
        let Some(fp) = self.device.as_deref() else {
            return false;
        };
        let named = self.profile.as_deref();
        super::person::check(st, named, fp, None).await.is_ok()
    }
}

impl Scoped {
    fn fill<'a>(&self, games: impl IntoIterator<Item = &'a mut crate::library::GameEntry>) {
        if let Some(p) = self.mine.as_deref() {
            crate::library::fill_mine(games, p);
        }
    }
}

/// Whether seat row `seat` runs on a person's own account, by the seat ledger. On Linux a seat
/// lists no command tile either way, so only Windows asks. A row the ledger doesn't name counts
/// as one: the view never shows a tile that seat would not.
pub(super) async fn on_own_account(seat: String) -> Result<bool, Response> {
    if !cfg!(windows) {
        return Ok(false);
    }
    let ledger = blocking("seat_check", crate::seats::ledger).await?;
    let row = ledger.seats.iter().find(|s| s.id.as_str() == seat);
    Ok(row.is_none_or(|s| s.kind.is_person()))
}

/// [`crate::library::proxy_art`], each URL asking for the art of the view's profile.
fn proxy_art_in(view: &crate::library::View, id: &str, art: &mut crate::library::Artwork) {
    crate::library::proxy_art(id, art);
    let Some(profile) = view.layer() else {
        return;
    };
    for slot in [
        &mut art.portrait,
        &mut art.hero,
        &mut art.logo,
        &mut art.header,
    ] {
        if let Some(url) = slot
            .as_mut()
            .filter(|u| u.starts_with("/api/v1/library/art/"))
        {
            url.push_str("&as=");
            url.push_str(profile);
        }
    }
}

/// `who.scope(st)`, or return its refusal from the handler.
macro_rules! scoped {
    ($who:expr, $st:expr) => {
        match $who.scope(&$st).await {
            Ok(s) => s,
            Err(refused) => return refused,
        }
    };
}

#[derive(Deserialize)]
pub(crate) struct LibraryQuery {
    provider: Option<String>,
    platform: Option<String>,
}

/// List every title this host knows, sorted by title.
///
/// Plugin-synced entries plus custom ones. Art the host can serve is rewritten to this API's
/// art proxy, local paths and remote URLs alike; a URL the proxy already refused passes
/// through. `?provider=` / `?platform=` (case-insensitive) narrow. `?as=` names a profile: the
/// library as it plays it, the box's with the profile's own layer on top, and each title it has
/// launched carries its own numbers in `stats.mine`.
///
/// The operator lane sees hidden titles (`hidden: true`) so the console can un-hide them; with
/// `as`, those the profile hides, and none the box hides. Every other lane is filtered upstream
/// and cannot tell they exist.
#[utoipa::path(
    get,
    path = "/library",
    tag = "library",
    operation_id = "getLibrary",
    params(
        ("provider" = Option<String>, Query, description = "Only entries owned by this external provider"),
        ("platform" = Option<String>, Query, description = "Only entries on this platform (case-insensitive, e.g. `PS2`)"),
        ("as" = Option<String>, Query, description = "Profile id: the library as that profile plays it, its own play stats in `stats.mine`"),
    ),
    responses(
        (status = OK, description = "Unified library across all stores (the operator's lane also gets hidden entries, flagged)", body = [crate::library::OperatorGameEntry]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn get_library(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<AuthLane>,
    Query(q): Query<LibraryQuery>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    // A list reads files and hashes every art slot; the runtime also carries session tasks.
    blocking("library_list", move || {
        let view = &scoped.view;
        // Operator list is a different type, not a flag, so a hidden title cannot reach a paired
        // client by forgetting a filter. Skip redaction here: this arm is the operator's token,
        // and the command line being shown is the one they typed.
        if lane.is_operator() {
            let mut rows = crate::library::all_games_for_operator(view);
            rows.retain(|r| matches_query(&r.entry, &q));
            crate::library::downloads::fill_free(rows.iter_mut().map(|r| &mut r.entry));
            scoped.fill(rows.iter_mut().map(|r| &mut r.entry));
            for r in &mut rows {
                proxy_art_in(view, &r.entry.id, &mut r.entry.art);
            }
            return Json(rows).into_response();
        }
        let mut games = match lane {
            AuthLane::Plugin => crate::library::all_games_for_plugins(view),
            _ => crate::library::all_games_for(view),
        };
        games.retain(|g| matches_query(g, &q));
        crate::library::downloads::fill_free(games.iter_mut());
        scoped.fill(games.iter_mut());
        // Rewrite to the art proxy: an on-host path a client cannot reach, and a CDN URL every
        // client would otherwise fetch over the WAN for itself.
        for g in &mut games {
            proxy_art_in(view, &g.id, &mut g.art);
        }
        for g in &mut games {
            redact_for_lane(g, &lane);
        }
        Json(games).into_response()
    })
    .await
    .unwrap_or_else(|stopped| stopped)
}

/// What a lane other than the operator's may not read. `cert_may_access` allows the library
/// reads, so paired clients see these bodies: a custom entry's `launch.value` is the operator's
/// shell command and is cleared, `kind` stays so launchability still renders. `ids` and
/// `filled` serve metadata sources and the console; a player needs neither, nor the folder a
/// title installs into.
fn redact_for_lane(g: &mut crate::library::GameEntry, lane: &AuthLane) {
    if lane.is_operator() {
        return;
    }
    if let Some(l) = g.launch.as_mut() {
        if l.kind == "command" {
            l.value.clear();
        }
    }
    if matches!(
        lane,
        AuthLane::Cert | AuthLane::Person | AuthLane::PersonVouched
    ) {
        g.ids.clear();
        g.filled.clear();
        if let Some(i) = g.install.as_mut() {
            i.target = None;
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct LibraryPageQuery {
    provider: Option<String>,
    platform: Option<String>,
    q: Option<String>,
    role: Option<String>,
    id: Option<String>,
    install: Option<String>,
    /// A rating, `none` or `held`.
    age: Option<String>,
    /// `true` narrows to hidden titles, for a caller that sees them; any other value is ignored.
    hidden: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
}

/// How many titles a platform holds under a page's other filters.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlatformCount {
    platform: String,
    count: usize,
}

/// One page of the library in title order.
#[derive(Serialize, ToSchema)]
pub(crate) struct LibraryPage {
    items: Vec<crate::library::OperatorGameEntry>,
    /// Hand back as `cursor` for the page after this one. Absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    /// Titles matching the filters, across every page.
    total: usize,
    /// Platforms among the titles matching every filter but `platform`, largest first.
    platforms: Vec<PlatformCount>,
    /// Titles not installed on this host among those matching every filter but `install`.
    /// Absent when there are none.
    #[serde(skip_serializing_if = "is_zero")]
    #[schema(required = false)]
    not_installed: usize,
    /// The ratings worth narrowing by (`age`) among the titles matching every other filter: each
    /// board that rated one, mildest first. Absent when no title has a rating.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<String>, required = false, example = json!(["PEGI 3", "PEGI 7"]))]
    age_limits: Vec<AgeRating>,
    /// The age limit of the profile in view, on the operator's lane. Absent: none.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false, example = "PEGI 12")]
    age_limit: Option<AgeRating>,
    /// The newest event seq when this page was built: pass it as `since` to
    /// `GET /library/changes` to hear every later change. Absent from an older host.
    #[schema(required = false)]
    event_seq: u64,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// 60 fills a wide grid a few rows deep; 200 bounds one response.
const PAGE_DEFAULT: u32 = 60;
const PAGE_MAX: u32 = 200;

fn encode_cursor(key: &(String, String)) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{}\0{}", key.0, key.1))
}

fn decode_cursor(cursor: &str) -> Option<(String, String)> {
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()?;
    let text = String::from_utf8(raw).ok()?;
    let (title, id) = text.split_once('\0')?;
    Some((title.to_string(), id.to_string()))
}

/// One page of the library.
///
/// Title order, `limit` titles a page (60 when absent, 200 at most). `next_cursor` names the
/// last title sent; pass it back as `cursor` for the next page. It is a place in the order, not
/// an offset: a title added or removed between two pages neither repeats nor skips one.
/// `q` matches inside the title, any case. `provider`, `platform`, `role` (`game`,
/// `launcher`) and `install` (`installed`, `missing`) narrow, and `id` names one title, for a
/// caller that needs only that entry. `age` names a rating (`PEGI 12`) and keeps the titles rated
/// up to it, as that age limit would; `none` keeps the titles with no rating, and `held`, on the
/// operator's lane, the ones the profile's age limit holds back. Lanes see what `GET /library` shows them, `as`
/// included. `hidden=true` lists only hidden titles: every one on the operator's lane, and to
/// a device that is the person of the profile `as` names, the titles that profile hides. Any
/// other caller gets the page it would get without it. `event_seq` is where
/// `GET /library/changes` picks up after this page.
#[utoipa::path(
    get,
    path = "/library/page",
    tag = "library",
    operation_id = "getLibraryPage",
    params(
        ("limit" = Option<u32>, Query, description = "Titles per page, 1 to 200. 60 when absent"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the page before"),
        ("q" = Option<String>, Query, description = "Only titles containing this text, any case"),
        ("provider" = Option<String>, Query, description = "Only entries owned by this external provider"),
        ("platform" = Option<String>, Query, description = "Only entries on this platform (case-insensitive, e.g. `PS2`)"),
        ("role" = Option<String>, Query, description = "`game` or `launcher`"),
        ("id" = Option<String>, Query, description = "Only the entry with this library id"),
        ("install" = Option<String>, Query, description = "`installed` (on this host) or `missing` (not installed)"),
        ("age" = Option<String>, Query, description = "A rating such as `PEGI 12`: only titles rated up to it. `none`: only titles with no rating. `held`: only titles the profile's age limit holds back, for the operator"),
        ("hidden" = Option<String>, Query, description = "`true`: only hidden titles, each `hidden: true`. The operator's lane sees every one; a device that is the person of the profile `as` names sees the titles that profile hides. Ignored for any other caller"),
        ("as" = Option<String>, Query, description = "Profile id: the library as that profile plays it, its own play stats in `stats.mine`"),
    ),
    responses(
        (status = OK, description = "One page, the total and the platform counts", body = LibraryPage),
        (status = BAD_REQUEST, description = "The cursor isn't one this host issued, or `age` is no rating it knows", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn get_library_page(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<AuthLane>,
    Query(q): Query<LibraryPageQuery>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    let after = match q.cursor.as_deref().filter(|c| !c.is_empty()) {
        None => None,
        Some(c) => match decode_cursor(c) {
            Some(key) => Some(key),
            None => return api_error_coded(StatusCode::BAD_REQUEST, "library_page_marker_invalid"),
        },
    };
    let age = match q.age.as_deref().filter(|a| !a.is_empty()) {
        None => None,
        Some(a) => match AgeFilter::parse(a) {
            Some(filter) => Some(filter),
            None => return api_error_coded(StatusCode::BAD_REQUEST, "age_rating_unknown"),
        },
    };
    let limit = q.limit.unwrap_or(PAGE_DEFAULT).clamp(1, PAGE_MAX) as usize;
    let only_hidden = q.hidden.as_deref() == Some("true")
        && (lane.is_operator() || (scoped.view.layer().is_some() && who.person(&st).await));
    blocking("library_list", move || {
        let view = &scoped.view;
        // Read before the list: a change that lands while it builds replays to a reader of the
        // page.
        let event_seq = crate::events::bus().newest();
        // Rows borrow the kept list: only the titles of this page are copied out of it.
        let library = match lane {
            AuthLane::Plugin => crate::library::sorted_games_for_plugins(view),
            _ => crate::library::sorted_games_for(view),
        };
        let held = crate::library::Withheld::load(view);
        let sees_all = lane.is_operator() || lane == AuthLane::Plugin;
        let needle = punktfunk_core::search::fold(q.q.as_deref().map(str::trim).unwrap_or(""));
        let narrow = LibraryQuery {
            provider: q.provider.clone(),
            platform: None,
        };
        let mut rows: Vec<(&crate::library::GameEntry, bool)> = library
            .iter()
            // A profile's view leaves out what the box hides; only the box brings it back.
            .filter(|g| view.layer().is_none() || !held.by_box.contains(&g.id))
            // Only the operator's lane sees a title the profile's age limit holds back.
            .filter(|g| lane.is_operator() || !held.age.holds(g))
            // A plugin's art and details serve every profile, whichever accounts this one chose.
            .filter(|g| sees_all || held.accounts.of(g).is_none())
            .map(|g| (g, held.hides(&g.id)))
            // Only the operator's lane sees a hidden title, and a person the ones its profile hides.
            .filter(|(_, hidden)| match only_hidden {
                true => *hidden,
                false => lane.is_operator() || !hidden,
            })
            .filter(|(g, _)| {
                matches_query(g, &narrow)
                    && (needle.is_empty()
                        || punktfunk_core::search::fold(&g.title).contains(&needle))
                    && q.id.as_deref().is_none_or(|id| g.id == id)
                    && match q.role.as_deref() {
                        Some("launcher") => g.role == crate::library::GameRole::Launcher,
                        Some("game") => g.role != crate::library::GameRole::Launcher,
                        _ => true,
                    }
            })
            .collect();
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for (g, _) in &rows {
            if let Some(p) = g.meta.platform.as_deref().filter(|p| !p.is_empty()) {
                *counts.entry(p.to_string()).or_default() += 1;
            }
        }
        let mut platforms: Vec<PlatformCount> = counts
            .into_iter()
            .map(|(platform, count)| PlatformCount { platform, count })
            .collect();
        platforms.sort_by(|a, b| b.count.cmp(&a.count).then(a.platform.cmp(&b.platform)));

        let by_platform = LibraryQuery {
            provider: None,
            platform: q.platform.clone(),
        };
        rows.retain(|(g, _)| matches_query(g, &by_platform));
        let missing =
            |g: &crate::library::GameEntry| g.install.as_ref().is_some_and(|i| i.missing());
        let not_installed = rows.iter().filter(|(g, _)| missing(g)).count();
        match q.install.as_deref() {
            Some("missing") => rows.retain(|(g, _)| missing(g)),
            Some("installed") => rows.retain(|(g, _)| !missing(g)),
            _ => {}
        }
        let rated = rows.iter().flat_map(|(g, _)| &g.meta.age_ratings);
        let age_limits = AgeRating::limits(rated.copied());
        if let Some(age) = age {
            rows.retain(|(g, _)| age.keeps(g, &held.age));
        }
        let total = rows.len();
        // The library arrives sorted by `sort_key` and the filters keep that order.
        let start = after.map_or(0, |key| rows.partition_point(|(g, _)| sort_key(g) <= key));
        let more = rows.len() > start + limit;
        let own = if lane.is_operator() {
            crate::library::OwnValues::load(view)
        } else {
            Default::default()
        };
        let mut items: Vec<crate::library::OperatorGameEntry> = rows
            .into_iter()
            .skip(start)
            .take(limit)
            .map(|(g, hidden)| crate::library::OperatorGameEntry {
                entry: g.clone(),
                hidden,
                profile: own.of(&g.id),
                age_limit: lane.is_operator().then(|| held.age.standing(g)).flatten(),
                by_account: held.accounts.of(g).filter(|_| lane.is_operator()),
                accounts: match lane.is_operator() {
                    true => held.accounts.names(g),
                    false => Vec::new(),
                },
            })
            .collect();
        let next_cursor = more
            .then(|| items.last().map(|r| encode_cursor(&sort_key(&r.entry))))
            .flatten();
        crate::library::downloads::fill_free(items.iter_mut().map(|r| &mut r.entry));
        scoped.fill(items.iter_mut().map(|r| &mut r.entry));
        for r in &mut items {
            proxy_art_in(view, &r.entry.id, &mut r.entry.art);
            redact_for_lane(&mut r.entry, &lane);
        }
        Json(LibraryPage {
            items,
            next_cursor,
            total,
            platforms,
            not_installed,
            age_limits,
            age_limit: held.age.limit.filter(|_| lane.is_operator()),
            event_seq,
        })
        .into_response()
    })
    .await
    .unwrap_or_else(|stopped| stopped)
}

/// What `age` narrows a page to.
#[derive(Clone, Copy)]
enum AgeFilter {
    UpTo(AgeRating),
    Unrated,
    Held,
}

impl AgeFilter {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::Unrated),
            "held" => Some(Self::Held),
            rating => AgeRating::parse(rating).map(Self::UpTo),
        }
    }

    fn keeps(self, g: &crate::library::GameEntry, limit: &crate::library::AgeLimit) -> bool {
        match self {
            Self::UpTo(rating) => rating.admits(&g.meta.age_ratings) == Some(true),
            Self::Unrated => g.meta.age_ratings.is_empty(),
            Self::Held => limit.holds(g),
        }
    }
}

/// Shared by both `get_library` arms so the filters cannot drift.
fn matches_query(g: &crate::library::GameEntry, q: &LibraryQuery) -> bool {
    if let Some(provider) = q.provider.as_deref().filter(|p| !p.is_empty()) {
        if g.provider.as_deref() != Some(provider) {
            return false;
        }
    }
    if let Some(platform) = q.platform.as_deref().filter(|p| !p.is_empty()) {
        if !g
            .meta
            .platform
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(platform))
        {
            return false;
        }
    }
    true
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct HiddenToggle {
    hidden: bool,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct HiddenState {
    id: String,
    hidden: bool,
}

/// Hide or un-hide one library title.
///
/// Curation, not access control: the title leaves every play surface and launch resolution
/// but is not deleted. The operator console still lists it (`hidden: true`) so it can return.
/// The id is not required to exist now — a plugin mid-sync or an unmounted drive would
/// otherwise refuse a choice that should stick. With `as`, the hide is that profile's own; it
/// cannot bring back a title the box hides. A paired device that is that locked profile's person
/// may set it too, hiding only a title the profile's library lists. Emits `library.changed` only
/// on a real change.
#[utoipa::path(
    put,
    path = "/library/hidden/{id}",
    tag = "library",
    operation_id = "setLibraryEntryHidden",
    params(
        ("id" = String, Path, description = "The library entry id (e.g. `steam:70`)"),
        ("as" = Option<String>, Query, description = "Profile id: hide it for that profile only"),
    ),
    request_body = HiddenToggle,
    responses(
        (status = OK, description = "Stored; the entry's visibility after the call", body = HiddenState),
        (status = BAD_REQUEST, description = "Empty entry id", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A device that isn't the person of the profile `as` names, or a plugin", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host, or a device hides a title the profile's library doesn't list", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the settings", body = ApiError),
    )
)]
pub(crate) async fn set_library_entry_hidden(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
    ApiJson(toggle): ApiJson<HiddenToggle>,
) -> Response {
    if id.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "entry id must not be empty");
    }
    let scoped = scoped!(who, st);
    let listed = || crate::library::lists(&scoped.view, &id);
    if let Some(refused) = unlisted(&who, toggle.hidden, listed) {
        return refused;
    }
    match crate::library::set_entry_hidden(&scoped.view, &id, toggle.hidden) {
        Ok(hidden) => {
            tracing::info!(entry = %id, hidden, "management API: library entry visibility set");
            Json(HiddenState { id, hidden }).into_response()
        }
        Err(e) => host_error("library change refused", &e),
    }
}

/// The age limit of the profile a call names; the owner and the box's own view have none.
fn no_age_limit() -> Response {
    api_error_coded(StatusCode::CONFLICT, "age_limit_needs_profile")
}

fn age_limit_answer(changed: anyhow::Result<Option<crate::library::AgeLimit>>) -> Response {
    match changed {
        Ok(Some(limit)) => Json(limit).into_response(),
        Ok(None) => no_age_limit(),
        Err(e) => host_error("age limit change refused", &e),
    }
}

/// A profile's age limit
///
/// The strictest rating the profile's library shows, and the titles the operator allows past it.
/// The operator's alone.
#[utoipa::path(
    get,
    path = "/library/age-limit",
    tag = "library",
    operation_id = "getAgeLimit",
    params(("as" = String, Query, description = "Profile id")),
    responses(
        (status = OK, description = "The limit; without `limit`, none is set", body = crate::library::AgeLimit),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "No profile named, or the owner", body = ApiError),
    )
)]
pub(crate) async fn get_age_limit(State(st): State<Arc<MgmtState>>, who: AsProfile) -> Response {
    let scoped = scoped!(who, st);
    if scoped.view.layer().is_none() {
        return no_age_limit();
    }
    Json(crate::library::AgeLimit::load(&scoped.view)).into_response()
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AgeLimitInput {
    /// The strictest rating to show, such as `PEGI 12`. `null` lifts the limit; leaving it out
    /// is refused.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(example = "PEGI 12")]
    limit: Option<String>,
}

/// Set a profile's age limit
///
/// The profile's library then lists and starts only titles rated up to `limit`. The limit's own
/// board decides where it rated a title, else the strictest age another board gave. A title with
/// no known rating, a launcher and a title added by hand on the profile's desktop are held back
/// until allowed (`PUT /library/allowed/{id}`). It limits the library, not what the profile's
/// desktop reaches. The operator's alone. Emits `library.changed` on a real change.
#[utoipa::path(
    put,
    path = "/library/age-limit",
    tag = "library",
    operation_id = "setAgeLimit",
    params(("as" = String, Query, description = "Profile id")),
    request_body = AgeLimitInput,
    responses(
        (status = OK, description = "Stored", body = crate::library::AgeLimit),
        (status = BAD_REQUEST, description = "A rating this host doesn't know", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "No profile named, or the owner", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the limit", body = ApiError),
    )
)]
pub(crate) async fn set_age_limit(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
    ApiJson(input): ApiJson<AgeLimitInput>,
) -> Response {
    let scoped = scoped!(who, st);
    let limit = match input.limit.as_deref().map(AgeRating::parse) {
        Some(None) => return api_error_coded(StatusCode::BAD_REQUEST, "age_rating_unknown"),
        Some(known) => known,
        None => None,
    };
    let changed = crate::library::set_age_limit(&scoped.view, limit);
    let name = limit.map(AgeRating::name);
    tracing::info!(
        profile = scoped.view.layer(),
        limit = name,
        "management API: age limit set"
    );
    age_limit_answer(changed)
}

/// Launcher accounts, and the ones a profile plays as
///
/// Each source whose plugin reported accounts, with the ones `as` chose; no `as` is the owner's.
/// Empty for a profile with a desktop of its own, whose own sign-in is its account. The
/// operator's alone.
#[utoipa::path(
    get,
    path = "/library/accounts",
    tag = "library",
    operation_id = "getLibraryAccounts",
    params(("as" = Option<String>, Query, description = "Profile id; absent for the owner")),
    responses(
        (status = OK, description = "The sources with accounts", body = Vec<crate::library::SourceAccounts>),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn get_library_accounts(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    Json(match has_own_sign_in(&scoped) {
        true => Vec::new(),
        false => crate::library::source_accounts(&scoped.view),
    })
    .into_response()
}

/// Whether the profile plays on a seat's desktop, signed in to launchers of its own.
fn has_own_sign_in(scoped: &Scoped) -> bool {
    matches!(scoped.whose, Whose::Seat { .. }) || scoped.view.reach.own_host
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AccountChoice {
    /// The account ids to play as; empty shows every account's titles.
    chosen: std::collections::BTreeSet<String>,
}

/// Choose the accounts a profile plays as
///
/// The profile's library then lists and starts the titles of `chosen`, and those every account
/// has. The owner's choice also says which non-Steam games a seat gets. It never narrows another
/// profile's library. The operator's alone. Emits `library.changed` on a real change.
#[utoipa::path(
    put,
    path = "/library/accounts/{source}",
    tag = "library",
    operation_id = "chooseLibraryAccounts",
    params(
        ("source" = String, Path, description = "The source, as `GET /library/accounts` names it"),
        ("as" = Option<String>, Query, description = "Profile id; absent for the owner"),
    ),
    request_body = AccountChoice,
    responses(
        (status = OK, description = "Stored: every source, as `GET /library/accounts` answers", body = Vec<crate::library::SourceAccounts>),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile, or the source no such account", body = ApiError),
        (status = CONFLICT, description = "The profile has a desktop of its own", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the choice", body = ApiError),
    )
)]
pub(crate) async fn choose_library_accounts(
    State(st): State<Arc<MgmtState>>,
    Path(source): Path<String>,
    who: AsProfile,
    ApiJson(input): ApiJson<AccountChoice>,
) -> Response {
    use crate::library::Chose;
    let scoped = scoped!(who, st);
    if has_own_sign_in(&scoped) {
        return api_error_coded(StatusCode::CONFLICT, "library_accounts_own_desktop");
    }
    match crate::library::choose_accounts(&scoped.view, &source, input.chosen) {
        Ok(Chose::Done(all)) => {
            tracing::info!(
                profile = scoped.view.layer(),
                source,
                "management API: launcher accounts chosen"
            );
            Json(all).into_response()
        }
        Ok(Chose::Unknown) => api_error_coded(StatusCode::NOT_FOUND, "library_account_unknown"),
        Err(e) => host_error("account choice refused", &e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AllowedToggle {
    allowed: bool,
}

/// Allow one title past a profile's age limit
///
/// The profile's library shows and starts it whatever its rating. Kept while the profile has no
/// limit. The id is not required to exist now. The operator's alone. Emits `library.changed` on a
/// real change.
#[utoipa::path(
    put,
    path = "/library/allowed/{id}",
    tag = "library",
    operation_id = "setAgeAllowed",
    params(
        ("id" = String, Path, description = "The library entry id (e.g. `steam:70`)"),
        ("as" = String, Query, description = "Profile id"),
    ),
    request_body = AllowedToggle,
    responses(
        (status = OK, description = "Stored", body = crate::library::AgeLimit),
        (status = BAD_REQUEST, description = "Empty entry id", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "No profile named, or the owner", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the limit", body = ApiError),
    )
)]
pub(crate) async fn set_age_allowed(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
    ApiJson(toggle): ApiJson<AllowedToggle>,
) -> Response {
    if id.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "entry id must not be empty");
    }
    let scoped = scoped!(who, st);
    let changed = crate::library::set_age_allowed(&scoped.view, &id, toggle.allowed);
    tracing::info!(
        profile = scoped.view.layer(),
        entry = %id,
        allowed = toggle.allowed,
        "management API: title allowed past the age limit"
    );
    age_limit_answer(changed)
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ScannerToggle {
    enabled: bool,
}

/// List library sources
///
/// One row per installed library plugin, with its enable state. Sources default to
/// enabled; disabling hides titles from the next read. The custom store is not a
/// source and is always on. Every row is
/// `origin: "plugin"`. With `as`, a source is off when the box or the profile turned it off, and
/// `off_by` says which.
#[utoipa::path(
    get,
    path = "/library/scanners",
    tag = "library",
    operation_id = "listLibraryScanners",
    params(("as" = Option<String>, Query, description = "Profile id: the sources as that profile has them")),
    responses(
        (status = OK, description = "This host's scanners with their enable state", body = [crate::library::ScannerInfo]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn list_library_scanners(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    Json(crate::library::list_scanners(&scoped.view)).into_response()
}

/// Enable or disable a library source.
///
/// Takes effect on the next library read. Disabling hides titles; the plugin may keep
/// reconciling while off. Nothing is deleted. With `as`, the switch is that profile's own: it
/// turns a source off for the profile, and cannot turn on one the box turned off. A paired device
/// that is that locked profile's person may set it too. Emits `library.changed` when the state
/// changes.
#[utoipa::path(
    put,
    path = "/library/scanners/{id}",
    tag = "library",
    operation_id = "setLibraryScanner",
    params(
        ("id" = String, Path, description = "The scanner id (e.g. `steam`)"),
        ("as" = Option<String>, Query, description = "Profile id: switch it for that profile only"),
    ),
    request_body = ScannerToggle,
    responses(
        (status = OK, description = "Toggle stored; the full scanner list", body = [crate::library::ScannerInfo]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin toggled another plugin's source or named a profile, or a device that isn't the person of the profile `as` names", body = ApiError),
        (status = NOT_FOUND, description = "No such scanner on this platform, or `as` names no profile on this host", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the settings", body = ApiError),
    )
)]
pub(crate) async fn set_library_scanner(
    State(st): State<Arc<MgmtState>>,
    OwnedId(id, _): OwnedId<AnyId>,
    who: AsProfile,
    ApiJson(toggle): ApiJson<ScannerToggle>,
) -> Response {
    let scoped = scoped!(who, st);
    match crate::library::set_scanner_enabled(&scoped.view, &id, toggle.enabled) {
        Ok(Some(scanners)) => {
            tracing::info!(
                scanner = %id,
                enabled = toggle.enabled,
                "management API: library scanner toggled"
            );
            Json(scanners).into_response()
        }
        Ok(None) => api_error(StatusCode::NOT_FOUND, "no such scanner on this platform"),
        Err(e) => host_error("library change refused", &e),
    }
}

/// Create a custom title
///
/// A user-curated entry. The host assigns a stable id, returned in the body. On a seat host it is
/// that host's own title, under an `own:` id, kept in its own config folder and run as its
/// account; the box lists its name, details and picture for the seat's profile. On a profile that
/// uses an existing account only that person adds one, from their own session.
#[utoipa::path(
    post,
    path = "/library/custom",
    tag = "library",
    operation_id = "createCustomGame",
    request_body = crate::library::CustomInput,
    responses(
        (status = CREATED, description = "Entry created", body = crate::library::CustomEntry),
        (status = BAD_REQUEST, description = "Empty title", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A field this lane may not set, or a seat on a person's own account", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn create_custom_game(
    Extension(lane): Extension<AuthLane>,
    ApiJson(input): ApiJson<crate::library::CustomInput>,
) -> Response {
    if input.title.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "title must not be empty");
    }
    if let Some((_, denied)) = check_entry_fields(
        lane,
        &input.art,
        input.launch.as_ref(),
        input.prep.as_deref().unwrap_or(&[]),
        input.icon.as_deref(),
    ) {
        return denied;
    }
    match crate::library::add_custom(input, lane == AuthLane::Person) {
        Ok(entry) => (StatusCode::CREATED, Json(entry)).into_response(),
        Err(e) => host_error("library change refused", &e),
    }
}

/// One custom entry as stored, `detect` and `prep` included
///
/// Operator lane only: the hint names host paths, which is why the catalog read
/// model leaves it out. The paired-cert allowlist names `GET /library` exactly. On a person's
/// own account a title of its own is that person's alone to read: any other lane gets the 404.

#[utoipa::path(
    get,
    path = "/library/custom/{id}",
    tag = "library",
    operation_id = "getCustomGame",
    params(("id" = String, Path, description = "The custom entry id (without the `custom:` prefix), or a seat host's own `own:` id")),
    responses(
        (status = OK, description = "The stored entry", body = crate::library::CustomEntry),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No custom entry with that id", body = ApiError),
    )
)]
pub(crate) async fn get_custom_game(
    Extension(lane): Extension<AuthLane>,
    Path(id): Path<String>,
) -> Response {
    let theirs = pf_paths::seat::own_account() && crate::library::is_own_id(&id);
    let found = (!theirs || lane == AuthLane::Person)
        .then(|| crate::library::get_custom(&id))
        .flatten();
    match found {
        Some(entry) => Json(entry).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no custom entry with that id"),
    }
}

#[utoipa::path(
    put,
    path = "/library/custom/{id}",
    tag = "library",
    operation_id = "updateCustomGame",
    params(("id" = String, Path, description = "The custom entry id (without the `custom:` prefix), or a seat host's own `own:` id")),
    request_body = crate::library::CustomInput,
    responses(
        (status = OK, description = "Entry updated", body = crate::library::CustomEntry),
        (status = BAD_REQUEST, description = "Empty title", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin named a row its own provider does not publish", body = ApiError),
        (status = NOT_FOUND, description = "No custom entry with that id", body = ApiError),
        (status = CONFLICT, description = "A seat host named a row of the box's", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn update_custom_game(
    Extension(lane): Extension<AuthLane>,
    who: Option<Extension<PluginIdentity>>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<crate::library::CustomInput>,
) -> Response {
    if let Some(refused) = not_this_seats_own(&id) {
        return refused;
    }
    if input.title.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "title must not be empty");
    }
    if let Some((_, denied)) = check_entry_fields(
        lane,
        &input.art,
        input.launch.as_ref(),
        input.prep.as_deref().unwrap_or(&[]),
        input.icon.as_deref(),
    ) {
        return denied;
    }
    if let Some(denied) = not_the_plugins_row(lane, who, &id) {
        return denied;
    }
    use crate::library::MutateOutcome;
    match crate::library::update_custom(&id, input, lane == AuthLane::Person) {
        Ok(MutateOutcome::Done(entry)) => Json(entry).into_response(),
        Ok(MutateOutcome::NotFound) => {
            api_error(StatusCode::NOT_FOUND, "no custom entry with that id")
        }
        Ok(MutateOutcome::ProviderOwned(p)) => api_error(
            StatusCode::CONFLICT,
            &format!("entry is owned by provider `{p}` — update it through its reconcile"),
        ),
        // Manual CRUD never requests a store claim; this arm is a programming error.
        Ok(MutateOutcome::StoreClaimed { .. }) => api_error_coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "library_entry_not_updated",
        ),
        Err(e) => host_error("library change refused", &e),
    }
}

#[utoipa::path(
    delete,
    path = "/library/custom/{id}",
    tag = "library",
    operation_id = "deleteCustomGame",
    params(("id" = String, Path, description = "The custom entry id (without the `custom:` prefix), or a seat host's own `own:` id")),
    responses(
        (status = NO_CONTENT, description = "Entry deleted"),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin named a row its own provider does not publish", body = ApiError),
        (status = NOT_FOUND, description = "No custom entry with that id", body = ApiError),
        (status = CONFLICT, description = "A seat host named a row of the box's", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn delete_custom_game(
    Extension(lane): Extension<AuthLane>,
    who: Option<Extension<PluginIdentity>>,
    Path(id): Path<String>,
) -> Response {
    if let Some(refused) = not_this_seats_own(&id) {
        return refused;
    }
    if let Some(denied) = not_the_plugins_row(lane, who, &id) {
        return denied;
    }
    use crate::library::MutateOutcome;
    match crate::library::delete_custom(&id) {
        Ok(MutateOutcome::Done(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(MutateOutcome::NotFound) => {
            api_error(StatusCode::NOT_FOUND, "no custom entry with that id")
        }
        Ok(MutateOutcome::ProviderOwned(p)) => api_error(
            StatusCode::CONFLICT,
            &format!(
                "entry is owned by provider `{p}` — remove it there, or DELETE the provider set"
            ),
        ),
        // Manual CRUD never requests a store claim; this arm is a programming error.
        Ok(MutateOutcome::StoreClaimed { .. }) => api_error_coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "library_entry_not_deleted",
        ),
        Err(e) => host_error("library change refused", &e),
    }
}

/// On a seat host a custom-entry write reaches its own titles alone: a row of the box's answers
/// the 409 every other library write there gets.
fn not_this_seats_own(id: &str) -> Option<Response> {
    let box_row = crate::library::keeps_own_titles() && !crate::library::is_own_id(id);
    box_row.then(seat_library_read_only)
}

/// On the plugin lane, a stored row its caller's provider does not publish answers 403: the
/// operator's rows and another plugin's are not a plugin's to change. The shared runner token
/// names no provider, so it owns none. An unknown id falls through to the 404.
fn not_the_plugins_row(
    lane: AuthLane,
    who: Option<Extension<PluginIdentity>>,
    id: &str,
) -> Option<Response> {
    if lane != AuthLane::Plugin {
        return None;
    }
    let row = crate::library::get_custom(id)?;
    let own = who.is_some_and(|Extension(PluginIdentity(me))| row.provider == Some(me));
    (!own).then(|| api_error_coded(StatusCode::FORBIDDEN, "library_entries_publisher_only"))
}

/// A seat host's own titles, as the box may see them
///
/// The custom entries this seat host keeps in its own config folder, each by its `own:` id,
/// title, art and details such as its publisher and age ratings: never how it starts. A cover on
/// its disk goes as this host's art path for it, never the file's. An answer over 2 MiB leaves the
/// descriptions out. The box asks when the seat's library changes and when the seat comes
/// up, and lists them for the seat's profile. A host that keeps none answers an empty list.
#[utoipa::path(
    get,
    path = "/library/own",
    tag = "library",
    operation_id = "listOwnTitles",
    responses(
        (status = OK, description = "This seat host's own titles", body = [crate::library::OwnTitle]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn list_own_titles() -> Json<Vec<crate::library::OwnTitle>> {
    Json(crate::library::published_own_titles())
}

/// Store a seat's own titles for its profile
///
/// What a seat host's `GET /library/own` answered, for the profile `as` names, on the host that
/// writes the library: the door hands it here, and a Windows box stores its seats' itself. Rows
/// are checked as an Art & Metadata source's are: a row with a bad id or title, a cover that is
/// neither `http(s)` nor the seat's art path for that slot, and a bad detail are dropped. An
/// answer that isn't a list, lists more than 500 or names an id twice is refused, and the stored
/// titles stay. Emits `library.changed` on a change.
#[utoipa::path(
    put,
    path = "/library/own",
    tag = "library",
    operation_id = "storeOwnTitles",
    params(("as" = String, Query, description = "Profile id: the profile whose seat answered")),
    request_body = Vec<crate::library::OwnTitle>,
    responses(
        (status = NO_CONTENT, description = "Stored"),
        (status = BAD_REQUEST, description = "Not an answer the box keeps", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "Not the admin lane", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "`as` names no profile with a seat of its own", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the titles", body = ApiError),
    )
)]
pub(crate) async fn store_own_titles(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
    body: axum::body::Bytes,
) -> Response {
    let scoped = scoped!(who, st);
    let profile = match (scoped.whose, scoped.view.layer()) {
        (Whose::Seat { .. }, Some(profile)) => profile.to_string(),
        _ => {
            return api_error(
                StatusCode::CONFLICT,
                "`as` names no profile with a seat of its own",
            )
        }
    };
    let titles = match crate::library::checked_own_titles(&profile, &body) {
        Ok(titles) => titles,
        Err(why) => return api_error(StatusCode::BAD_REQUEST, &why),
    };
    match crate::library::store_own_titles(&profile, titles) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => host_error("library change refused", &e),
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct ProviderRemoved {
    removed: usize,
}

#[derive(Deserialize)]
pub(crate) struct ReconcileQuery {
    /// Claim this store so entries take `<store>:<external_id>` instead of `custom:<id>`.
    store: Option<String>,
}

/// Replace a provider's entries
///
/// The payload is the desired set, keyed by `external_id`. The host diffs, keeps surviving
/// host ids stable, and drops orphans. Empty array removes everything this provider owns.
/// Emits `library.changed` with the provider as `source` when its rows or claim change.
///
/// `?store=` claims that store: entries surface as `<store>:<external_id>` with the store
/// badge. One provider per store; a second claimant gets 409. Release the claim with
/// `DELETE`, not an empty reconcile — a store can have zero installed titles.
#[utoipa::path(
    put,
    path = "/library/provider/{provider}",
    tag = "library",
    operation_id = "reconcileProviderEntries",
    params(
        ("provider" = String, Path, description = "The provider id ([a-z0-9._-], `manual` reserved)"),
        ("store" = Option<String>, Query, description = "Claim this store for the provider ([a-z0-9_-], `custom`/`own`/`manual` reserved)"),
    ),
    request_body = Vec<crate::library::ProviderEntryInput>,
    responses(
        (status = OK, description = "The provider's resulting entries (host ids assigned/kept)", body = [crate::library::CustomEntry]),
        (status = BAD_REQUEST, description = "Invalid provider id, store id, or payload", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = CONFLICT, description = "That store is already claimed by another provider", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn reconcile_provider_entries(
    Extension(lane): Extension<AuthLane>,
    OwnedId(provider, _): OwnedId<ProviderId>,
    Query(q): Query<ReconcileQuery>,
    ApiJson(inputs): ApiJson<Vec<crate::library::ProviderEntryInput>>,
) -> Response {
    let store = q.store.filter(|s| !s.is_empty());
    // Validation, art checks and the catalog diff read files and the registry. A plugin's timer
    // repeats them every tick, so they run off the async workers.
    tokio::task::spawn_blocking(move || reconcile_provider_now(lane, provider, store, inputs))
        .await
        .unwrap_or_else(|e| host_error("library change refused", &e))
}

/// [`reconcile_provider_entries`] once the extractors have run. Blocking IO.
fn reconcile_provider_now(
    lane: AuthLane,
    provider: String,
    store: Option<String>,
    mut inputs: Vec<crate::library::ProviderEntryInput>,
) -> Response {
    if let Some(store) = &store {
        if let Err(e) = crate::library::validate_store_claim(store) {
            return api_error(StatusCode::BAD_REQUEST, &e);
        }
    }
    match crate::library::validate_provider_payload(&provider, &mut inputs) {
        Err(e) => return api_error(StatusCode::BAD_REQUEST, &e),
        // One warn per reconcile: a template that misses its roots misses every entry.
        Ok(dropped) => {
            if let Some((id, reason)) = dropped.first() {
                tracing::warn!(
                    provider,
                    dropped = dropped.len(),
                    first = %id,
                    reason = %reason,
                    "library reconcile dropped entries this host would not launch"
                );
            }
        }
    }
    // Check every entry: one privileged field anywhere is one command the host would run.
    // Art is not in this refusal — an unservable cover is stripped below so one bad
    // thumbnail cannot drop the store. Privileged fields still 403 the write.
    for (i, e) in inputs.iter().enumerate() {
        if let Some((reason, denied)) =
            check_privileged_fields(lane, e.launch.as_ref(), &e.prep, e.icon.as_deref())
        {
            tracing::warn!(
                provider,
                index = i,
                title = %e.title,
                reason = %reason,
                "library reconcile refused"
            );
            return denied;
        }
    }
    // A launcher this host cannot open is a fact about the box; drop that tile, not the set.
    for (title, value) in crate::library::sanitize_launcher_entries(&mut inputs) {
        tracing::warn!(
            provider,
            launcher = %value,
            title = %title,
            "library reconcile: dropped a launcher tile this host cannot open — the rest of the \
             payload still syncs. Install the launcher, or turn the tile off in the plugin's config"
        );
    }
    // One warn for the batch: a root mismatch misses every cover; per-entry would flood the log.
    let mut dropped_art = 0usize;
    let mut first_dropped: Option<(String, &'static str, String)> = None;
    for e in inputs.iter_mut() {
        for (field, value) in crate::library::sanitize_art_paths(&mut e.art) {
            dropped_art += 1;
            first_dropped.get_or_insert_with(|| (e.title.clone(), field, value));
        }
    }
    if let Some((title, field, path)) = first_dropped {
        tracing::warn!(
            provider,
            dropped = dropped_art,
            example_title = %title,
            example_field = field,
            example_path = %path,
            "library reconcile: dropped local art the proxy may not serve — these entries still \
             sync, but their covers will be blank. The path must be an image file (jpg/png/webp/\
             gif/bmp/ico/tga) inside an allowed art root; set PUNKTFUNK_LIBRARY_ART_ROOTS if this \
             library's art lives outside the defaults"
        );
    }
    match crate::library::reconcile_provider(&provider, store.as_deref(), inputs) {
        Ok(crate::library::MutateOutcome::Done(entries)) => {
            tracing::info!(
                provider,
                store = store.as_deref().unwrap_or("-"),
                count = entries.len(),
                "library provider reconciled"
            );
            Json(entries).into_response()
        }
        Ok(crate::library::MutateOutcome::StoreClaimed { store, provider }) => api_error(
            StatusCode::CONFLICT,
            &format!("store `{store}` is already claimed by provider `{provider}`"),
        ),
        Ok(_) => api_error_coded(StatusCode::INTERNAL_SERVER_ERROR, "library_not_updated"),
        Err(e) => host_error("library change refused", &e),
    }
}

/// Delete a provider's entries
///
/// Everything owned by `{provider}`, for plugin uninstall. Emits `library.changed`
/// when anything was removed.
#[utoipa::path(
    delete,
    path = "/library/provider/{provider}",
    tag = "library",
    operation_id = "deleteProviderEntries",
    params(("provider" = String, Path, description = "The provider id")),
    responses(
        (status = OK, description = "How many entries were removed", body = ProviderRemoved),
        (status = BAD_REQUEST, description = "Invalid provider id", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn delete_provider_entries(OwnedId(provider, _): OwnedId<ProviderId>) -> Response {
    match crate::library::delete_provider(&provider) {
        Ok(removed) => {
            if removed > 0 {
                tracing::info!(provider, removed, "library provider entries removed");
            }
            // Entries are gone; drop the liveness lease so a missing provider cannot hold it open.
            crate::runstate::forget(&provider);
            Json(ProviderRemoved { removed }).into_response()
        }
        Err(e) => host_error("library change refused", &e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RunningTitle {
    /// Same key the reconcile payload uses.
    pub external_id: String,
    /// Pid the provider started, when it knows one. Re-resolved and pinned to start time
    /// before any signal; a stale or recycled pid contributes nothing.
    #[serde(default)]
    pub pid: Option<u32>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ProviderRunningInput {
    /// Complete running set, not a delta: anything absent is reported as stopped.
    #[serde(default)]
    pub running: Vec<RunningTitle>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ProviderAccountsInput {
    /// Every account the launcher knows on this host. At most 32; a row with a bad or repeated id
    /// is dropped.
    accounts: Vec<crate::library::LauncherAccount>,
}

/// Report a launcher's accounts
///
/// The whole list, not a delta. The console offers them per profile, and an entry of `PUT
/// /library/provider/{provider}` names the ones it belongs to in `accounts` and the ones that
/// hide it in `hidden_by`. Send it before the entries. Emits `library.changed` on a change.
#[utoipa::path(
    put,
    path = "/library/provider/{provider}/accounts",
    tag = "library",
    operation_id = "reportProviderAccounts",
    params(("provider" = String, Path, description = "The provider id ([a-z0-9._-], `manual` reserved)")),
    request_body = ProviderAccountsInput,
    responses(
        (status = NO_CONTENT, description = "Stored"),
        (status = BAD_REQUEST, description = "Invalid provider id or payload", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin reported another plugin's accounts", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the catalog", body = ApiError),
    )
)]
pub(crate) async fn report_provider_accounts(
    OwnedId(provider, _): OwnedId<ProviderId>,
    ApiJson(input): ApiJson<ProviderAccountsInput>,
) -> Response {
    match crate::library::report_accounts(&provider, input.accounts) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => host_error("library change refused", &e),
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct ProviderRunningAccepted {
    matched: usize,
    /// Ignored because no such entry exists (report raced a reconcile).
    unknown: usize,
    /// Seconds this report stays authoritative without being restated.
    ttl_s: u64,
}

/// Report which of a provider's titles are running.
///
/// Live counterpart to reconcile `detect` hints: the body is the complete running set
/// ([`crate::runstate`]). Missed events and plugin restarts self-correct on the next PUT.
///
/// Authoritative for [`crate::runstate::REPORT_TTL`] unless restated; a dead plugin then
/// falls back to process scanning. Re-report on change and on a timer inside the window.
/// Titles the provider does not currently publish count as `unknown`, not an error — a
/// report may race its own reconcile.
#[utoipa::path(
    put,
    path = "/library/provider/{provider}/running",
    tag = "library",
    operation_id = "reportProviderRunning",
    params(("provider" = String, Path, description = "The provider id ([a-z0-9._-], `manual` reserved)")),
    request_body = ProviderRunningInput,
    responses(
        (status = OK, description = "The report was accepted", body = ProviderRunningAccepted),
        (status = BAD_REQUEST, description = "Invalid provider id or payload", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin reported another plugin's titles", body = ApiError),
    )
)]
pub(crate) async fn report_provider_running(
    // Another plugin's report would end or prolong that provider's game lease.
    OwnedId(provider, _): OwnedId<ProviderId>,
    ApiJson(input): ApiJson<ProviderRunningInput>,
) -> Response {
    // Map the provider's `external_id`s to catalog library ids. Only published entries
    // resolve, so a report cannot name a title it does not own.
    let mine: Vec<(String, String)> = crate::library::map_provider_rows(&provider, |e| {
        let external = e.external_id.clone()?;
        Some((external, crate::library::library_id_for(e)))
    });
    let owned: std::collections::HashSet<String> = mine.iter().map(|(_, id)| id.clone()).collect();

    let mut running = std::collections::HashMap::new();
    let mut unknown = 0usize;
    for t in &input.running {
        match mine.iter().find(|(external, _)| *external == t.external_id) {
            Some((_, id)) => {
                running.insert(id.clone(), t.pid);
            }
            None => unknown += 1,
        }
    }
    let matched = running.len();
    tracing::debug!(
        provider,
        owned = owned.len(),
        matched,
        unknown,
        "provider liveness report"
    );
    crate::runstate::report(&provider, owned, running);
    Json(ProviderRunningAccepted {
        matched,
        unknown,
        ttl_s: crate::runstate::REPORT_TTL.as_secs(),
    })
    .into_response()
}

#[derive(Serialize, ToSchema)]
pub(crate) struct MetadataAccepted {
    /// Entries the host kept.
    entries: usize,
    /// Values dropped because the host does not store them (non-`http(s)` art, overlong text).
    dropped: usize,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct MetadataRemoved {
    removed: bool,
}

/// Replace an Art & Metadata source's result
///
/// Everything the source has, keyed by library id: art for the four slots and `GameMeta`
/// fields. The host merges it into `GET /library` at read time; a source fills only what the
/// entry lacks unless the operator set it to replace art. A value the host does not store is
/// dropped, not refused. A new source takes its place in the order by `matching`, exact first.
/// Emits `library.changed` with the source as `source` when anything changed.
#[utoipa::path(
    put,
    path = "/library/metadata/{source}",
    tag = "library",
    operation_id = "putLibraryMetadata",
    params(("source" = String, Path, description = "The source's plugin id ([a-z0-9._-], `manual` reserved)")),
    request_body = crate::library::MetadataInput,
    responses(
        (status = OK, description = "Stored; what the host kept", body = MetadataAccepted),
        (status = BAD_REQUEST, description = "Invalid source id or payload", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin wrote another plugin's source", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the result", body = ApiError),
    )
)]
pub(crate) async fn put_library_metadata(
    OwnedId(source, _): OwnedId<ProviderId>,
    ApiJson(input): ApiJson<crate::library::MetadataInput>,
) -> Response {
    match crate::library::put_metadata(&source, input) {
        Ok((entries, dropped)) => {
            if dropped > 0 {
                tracing::warn!(
                    source,
                    dropped,
                    "library metadata: dropped values the host does not store — art must be an \
                     http(s) URL, short fields at most 256 characters"
                );
            }
            tracing::debug!(source, entries, "library metadata stored");
            Json(MetadataAccepted { entries, dropped }).into_response()
        }
        Err(e) => host_error("library change refused", &e),
    }
}

/// Forget an Art & Metadata source
///
/// Its result and its place in the order, for plugin uninstall. Emits `library.changed`
/// when there was anything to forget.
#[utoipa::path(
    delete,
    path = "/library/metadata/{source}",
    tag = "library",
    operation_id = "deleteLibraryMetadata",
    params(("source" = String, Path, description = "The source's plugin id")),
    responses(
        (status = OK, description = "Whether anything was removed", body = MetadataRemoved),
        (status = BAD_REQUEST, description = "Invalid source id", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A plugin removed another plugin's source", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the settings", body = ApiError),
    )
)]
pub(crate) async fn delete_library_metadata(OwnedId(source, _): OwnedId<ProviderId>) -> Response {
    match crate::library::delete_metadata(&source) {
        Ok(removed) => Json(MetadataRemoved { removed }).into_response(),
        Err(e) => host_error("library change refused", &e),
    }
}

/// List Art & Metadata sources
///
/// Every source that has pushed a result, in the operator's order, with its switches and how
/// many entries it has something for.
#[utoipa::path(
    get,
    path = "/library/metadata",
    tag = "library",
    operation_id = "listLibraryMetadata",
    responses(
        (status = OK, description = "Sources in the operator's order", body = [crate::library::MetadataSourceInfo]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
    )
)]
pub(crate) async fn list_library_metadata() -> Json<Vec<crate::library::MetadataSourceInfo>> {
    Json(crate::library::list_metadata_sources())
}

/// Order and switch Art & Metadata sources
///
/// The array is the new order; each row sets `enabled` and `replace` ("Use for every game",
/// art only). A source the array leaves out keeps its switches and goes after the named ones.
/// Emits `library.changed`.
#[utoipa::path(
    put,
    path = "/library/metadata",
    tag = "library",
    operation_id = "setLibraryMetadata",
    request_body = Vec<crate::library::MetadataSourceUpdate>,
    responses(
        (status = OK, description = "Stored; the sources in their new order", body = [crate::library::MetadataSourceInfo]),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the settings", body = ApiError),
    )
)]
pub(crate) async fn set_library_metadata(
    ApiJson(updates): ApiJson<Vec<crate::library::MetadataSourceUpdate>>,
) -> Response {
    match crate::library::set_metadata_sources(&updates) {
        Ok(sources) => {
            tracing::info!(
                sources = sources.len(),
                "management API: metadata sources set"
            );
            Json(sources).into_response()
        }
        Err(e) => host_error("library change refused", &e),
    }
}

/// Pick the art for one slot of a library entry
///
/// The operator's choice beats the entry's own art and every metadata source, and survives
/// the provider's next reconcile. `url: null` clears the pick. The id is not required to
/// exist now, as with hiding. With `as`, the pick is that profile's own and beats the box's for
/// the same slot. Emits `library.changed`.
#[utoipa::path(
    put,
    path = "/library/picks/{id}",
    tag = "library",
    operation_id = "setLibraryArtPick",
    params(
        ("id" = String, Path, description = "The library entry id (e.g. `steam:70`)"),
        ("as" = Option<String>, Query, description = "Profile id: pick it for that profile only"),
    ),
    request_body = crate::library::ArtPickInput,
    responses(
        (status = OK, description = "Stored; the entry's picks after the call", body = crate::library::Artwork),
        (status = BAD_REQUEST, description = "Empty id, unknown kind, or a URL that is not http(s)", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the picks", body = ApiError),
    )
)]
pub(crate) async fn set_library_art_pick(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
    ApiJson(input): ApiJson<crate::library::ArtPickInput>,
) -> Response {
    if id.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "entry id must not be empty");
    }
    let Some(kind) = crate::library::ArtKind::parse(&input.kind) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "kind must be portrait, hero, logo or header",
        );
    };
    if input
        .url
        .as_deref()
        .is_some_and(|u| !crate::library::valid_remote_url(u))
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "url must be an http(s) URL of at most 2048 characters",
        );
    }
    let scoped = scoped!(who, st);
    match crate::library::set_art_pick(&scoped.view, &id, kind, input.url) {
        Ok(picks) => {
            tracing::info!(entry = %id, kind = kind.name(), "management API: library art picked");
            Json(picks).into_response()
        }
        Err(e) => host_error("library change refused", &e),
    }
}

/// The answer to a refused game-override write.
fn override_refused(e: crate::library::OverrideError) -> Response {
    use crate::library::OverrideError as E;
    use punktfunk_core::game_overrides as go;
    let invalid = |text: String| api_error(StatusCode::BAD_REQUEST, &text);
    match e {
        E::Invalid("lines") => invalid(format!(
            "lines must be {} to {}",
            go::MIN_LINES,
            go::MAX_LINES
        )),
        E::Invalid("hz") => invalid(format!("hz must be {} to {}", go::MIN_HZ, go::MAX_HZ)),
        E::Invalid("name") => invalid(format!(
            "a shared override needs a name of 1 to {} characters",
            go::MAX_NAME_LEN
        )),
        E::Invalid("set") => invalid(
            "set must be a shared override's id, with no values of its own beside it".into(),
        ),
        E::Invalid("none") => invalid("none stands alone, and only a game's entry takes it".into()),
        E::Invalid(field) => invalid(format!("{field} is not a value the host knows")),
        E::NameTaken => api_error_coded(StatusCode::CONFLICT, "library_override_name_taken"),
        E::NoSuchSet => api_error(StatusCode::NOT_FOUND, "no shared override with that id"),
        E::Save(e) => host_error("library change refused", &e),
    }
}

/// The body of `GET /library/overrides`.
#[derive(Serialize, ToSchema)]
pub(crate) struct OverridesAnswer {
    #[serde(flatten)]
    doc: crate::library::OverridesDoc,
    /// With `as` naming a profile with a layer of its own: the box's shared overrides by id,
    /// which that profile's entries may name with `set`. Read only here.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false, value_type = Option<BTreeMap<String, crate::library::GameOverridesSchema>>)]
    box_sets: Option<BTreeMap<String, punktfunk_core::game_overrides::GameOverrides>>,
    /// Beside `box_sets`: the box's entries for the games that profile's library lists, which
    /// apply where it has none of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    box_games: Option<BTreeMap<String, crate::library::OverrideEntry>>,
    /// Beside `box_sets`: the box's entries for the sources with a title in that library.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    box_sources: Option<BTreeMap<String, crate::library::OverrideEntry>>,
}

/// Read the game overrides
///
/// The shared overrides, each game's entry and each source's, as `library-overrides.json`
/// holds them. `GET /library` carries what each title resolves to. With `as`, the profile's own
/// file: where it has an entry for a game or its source, that entry wins over the box's. Beside
/// it, `box_sets`: the box's shared overrides it may point at, which only the console changes,
/// and `box_games` and `box_sources`: the box's entries for what that profile's library lists.
#[utoipa::path(
    get,
    path = "/library/overrides",
    tag = "library",
    operation_id = "getLibraryOverrides",
    params(("as" = Option<String>, Query, description = "Profile id: that profile's own overrides")),
    responses(
        (status = OK, description = "The shared overrides and every game's and source's entry", body = OverridesAnswer),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn get_library_overrides(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    let view = &scoped.view;
    let doc = crate::library::load_overrides(view);
    let mut answer = OverridesAnswer {
        doc,
        box_sets: None,
        box_games: None,
        box_sources: None,
    };
    if view.layer().is_some() {
        let mut base = crate::library::load_overrides(&view.base());
        answer.box_sets = Some(std::mem::take(&mut base.sets));
        // Only what this profile's library lists: the box's other titles stay the box's.
        let (games, sources) = crate::library::listed_entries(view, base);
        (answer.box_games, answer.box_sources) = (Some(games), Some(sources));
    }
    Json(answer).into_response()
}

/// Create a shared override
///
/// A named set of stream settings that games and sources point at. The host assigns its id.
/// With `as`, it is that profile's own.
#[utoipa::path(
    post,
    path = "/library/overrides/sets",
    tag = "library",
    operation_id = "createOverrideSet",
    params(("as" = Option<String>, Query, description = "Profile id: create it for that profile")),
    request_body = crate::library::GameOverridesSchema,
    responses(
        (status = CREATED, description = "Created, with its id", body = crate::library::OverrideSet),
        (status = BAD_REQUEST, description = "No name, or a value out of range", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "`as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "Another shared override has this name", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the overrides", body = ApiError),
    )
)]
pub(crate) async fn create_override_set(
    State(st): State<Arc<MgmtState>>,
    who: AsProfile,
    ApiJson(values): ApiJson<punktfunk_core::game_overrides::GameOverrides>,
) -> Response {
    let scoped = scoped!(who, st);
    match crate::library::create_override_set(&scoped.view, values) {
        Ok(set) => {
            tracing::info!(set = %set.id, "management API: shared override created");
            (StatusCode::CREATED, Json(set)).into_response()
        }
        Err(e) => override_refused(e),
    }
}

/// Change a shared override
///
/// A field left out keeps its value; `null` clears it. Every game and source that uses it
/// follows. With `as`, one of that profile's own. Emits `library.changed` for each source they
/// belong to.
#[utoipa::path(
    put,
    path = "/library/overrides/sets/{id}",
    tag = "library",
    operation_id = "updateOverrideSet",
    params(
        ("id" = String, Path, description = "The shared override's id"),
        ("as" = Option<String>, Query, description = "Profile id: one of that profile's own"),
    ),
    request_body = crate::library::OverrideSetPatch,
    responses(
        (status = OK, description = "Stored; the shared override after the call", body = crate::library::OverrideSet),
        (status = BAD_REQUEST, description = "No name left, or a value out of range", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No shared override with that id, or `as` names no profile on this host", body = ApiError),
        (status = CONFLICT, description = "Another shared override has this name", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the overrides", body = ApiError),
    )
)]
pub(crate) async fn update_override_set(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
    ApiJson(patch): ApiJson<crate::library::OverrideSetPatch>,
) -> Response {
    let scoped = scoped!(who, st);
    match crate::library::update_override_set(&scoped.view, &id, patch) {
        Ok(set) => {
            tracing::info!(set = %id, "management API: shared override changed");
            Json(set).into_response()
        }
        Err(e) => override_refused(e),
    }
}

/// Delete a shared override
///
/// The games and sources that used it lose their entry and go back to what the device
/// decides. The answer counts them. With `as`, one of that profile's own, and only its entries
/// lose theirs. Emits `library.changed` for each source they belong to.
#[utoipa::path(
    delete,
    path = "/library/overrides/sets/{id}",
    tag = "library",
    operation_id = "deleteOverrideSet",
    params(
        ("id" = String, Path, description = "The shared override's id"),
        ("as" = Option<String>, Query, description = "Profile id: one of that profile's own"),
    ),
    responses(
        (status = OK, description = "Deleted; how many games and sources used it", body = crate::library::OverrideUsers),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = NOT_FOUND, description = "No shared override with that id, or `as` names no profile on this host", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the overrides", body = ApiError),
    )
)]
pub(crate) async fn delete_override_set(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
) -> Response {
    let scoped = scoped!(who, st);
    match crate::library::delete_override_set(&scoped.view, &id) {
        Ok(users) => {
            tracing::info!(
                set = %id,
                games = users.games,
                sources = users.sources,
                "management API: shared override deleted"
            );
            Json(users).into_response()
        }
        Err(e) => override_refused(e),
    }
}

/// Set one game's overrides
///
/// `{ "set": id }` points the game at a shared override; fields alone are its own values;
/// `{ "none": true }` leaves it to the device, whatever the source sets; `{}` clears its entry,
/// and the game takes its source's. The id is not required to exist now, as with hiding.
/// With `as`, the entry is that profile's own and `set` may name the box's shared override or
/// the profile's; `{}` hands the game back to the box's entry. A paired device that is that
/// locked profile's person may set it too, for a title the profile's library lists. Emits
/// `library.changed`.
#[utoipa::path(
    put,
    path = "/library/overrides/games/{id}",
    tag = "library",
    operation_id = "setGameOverrides",
    params(
        ("id" = String, Path, description = "The library entry id (e.g. `steam:70`)"),
        ("as" = Option<String>, Query, description = "Profile id: set it for that profile only"),
    ),
    request_body = crate::library::OverrideEntry,
    responses(
        (status = OK, description = "Stored; the game's entry after the call", body = crate::library::OverrideEntry),
        (status = BAD_REQUEST, description = "Empty id, a value out of range, or `set` or `none` beside another field", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A device that isn't the person of the profile `as` names, or a plugin", body = ApiError),
        (status = NOT_FOUND, description = "`set` names no shared override, `as` names no profile on this host, or a device names a title the profile's library doesn't list", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the overrides", body = ApiError),
    )
)]
pub(crate) async fn set_game_overrides(
    State(st): State<Arc<MgmtState>>,
    Path(id): Path<String>,
    who: AsProfile,
    ApiJson(entry): ApiJson<crate::library::OverrideEntry>,
) -> Response {
    if id.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "entry id must not be empty");
    }
    let scoped = scoped!(who, st);
    let listed = || crate::library::lists(&scoped.view, &id);
    if let Some(refused) = unlisted(&who, !entry.is_empty(), listed) {
        return refused;
    }
    match crate::library::set_game_overrides(&scoped.view, &id, entry) {
        Ok(entry) => {
            tracing::info!(entry = %id, "management API: game overrides set");
            Json(entry).into_response()
        }
        Err(e) => override_refused(e),
    }
}

/// Set one source's overrides
///
/// The same body as a game's, without `none`: `{}` clears the source's entry. Each title of
/// the source without an entry of its own takes it. With `as`, the entry is that profile's own
/// and `set` may name the box's shared override or the profile's. A paired device that is that
/// locked profile's person, and that profile's person session, may set it too, for a source
/// with a title the profile's library lists. Emits `library.changed`.
#[utoipa::path(
    put,
    path = "/library/overrides/sources/{source}",
    tag = "library",
    operation_id = "setSourceOverrides",
    params(
        ("source" = String, Path, description = "The source, the store part of a library id (e.g. `lutris`)"),
        ("as" = Option<String>, Query, description = "Profile id: set it for that profile only"),
    ),
    request_body = crate::library::OverrideEntry,
    responses(
        (status = OK, description = "Stored; the source's entry after the call", body = crate::library::OverrideEntry),
        (status = BAD_REQUEST, description = "Empty source, a value out of range, `set` beside values, or `none`", body = ApiError),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A device that isn't the person of the profile `as` names, or a plugin", body = ApiError),
        (status = NOT_FOUND, description = "`set` names no shared override, `as` names no profile on this host, or a device or person names a source with no title in the profile's library", body = ApiError),
        (status = INTERNAL_SERVER_ERROR, description = "Couldn't save the overrides", body = ApiError),
    )
)]
pub(crate) async fn set_source_overrides(
    State(st): State<Arc<MgmtState>>,
    Path(source): Path<String>,
    who: AsProfile,
    ApiJson(entry): ApiJson<crate::library::OverrideEntry>,
) -> Response {
    if source.trim().is_empty() || source.contains(':') {
        return api_error(
            StatusCode::BAD_REQUEST,
            "source must be a store name, with no `:`",
        );
    }
    let scoped = scoped!(who, st);
    let listed = || crate::library::lists_source(&scoped.view, &source);
    if let Some(refused) = unlisted(&who, !entry.is_empty(), listed) {
        return refused;
    }
    match crate::library::set_source_overrides(&scoped.view, &source, entry) {
        Ok(entry) => {
            tracing::info!(source = %source, "management API: source overrides set");
            Json(entry).into_response()
        }
        Err(e) => override_refused(e),
    }
}

/// Stream one cover-art image for a library entry.
///
/// Resolves `kind` (`portrait` | `hero` | `logo` | `header`) for a catalog id and returns the
/// bytes: a launcher's cover cache on the host disk, or a remote URL the host fetches once on
/// the first miss and then serves from its own store. Unknown id or kind is 404 so the client
/// can try the next candidate, and so is a URL the fetch refused — `GET /library` advertises
/// that one verbatim again. The response carries `Cache-Control` and an `ETag` of the bytes; a
/// request whose `If-None-Match` names that tag gets 304 with no body. On a Linux door the
/// covers are in the owner's home, and the owner's host serves them while it runs. A cover of a
/// profile's own title on its seat's disk comes from that seat's host while it runs. With `as`,
/// the art as that profile sees it: its own picks first.
///
/// `v` is the version `GET /library` listed the cover under. A host that lists another for the
/// slot answers `Cache-Control: no-store`: the door's library copy trails the owner's, and its
/// cover kept under the owner's newer URL would show for a day.
#[utoipa::path(
    get,
    path = "/library/art/{id}/{kind}",
    tag = "library",
    operation_id = "getLibraryArt",
    params(
        ("id" = String, Path, description = "The store-qualified library id, e.g. `steam:570`"),
        ("kind" = String, Path, description = "`portrait` | `hero` | `logo` | `header`"),
        ("as" = Option<String>, Query, description = "Profile id: the art as that profile sees it"),
        ("v" = Option<String>, Query, description = "The cover's version, as `GET /library` listed it"),
        ("If-None-Match" = Option<String>, Header, description = "An `ETag` from an earlier response"),
    ),
    responses(
        (status = OK, description = "Image bytes", content_type = "image/jpeg"),
        (status = NOT_MODIFIED, description = "The tag in `If-None-Match` is current"),
        (status = UNAUTHORIZED, description = "Missing or invalid credentials", body = ApiError),
        (status = NOT_FOUND, description = "No art of that kind for that id, or `as` names no profile on this host", body = ApiError),
    )
)]
pub(crate) async fn get_library_art(
    State(st): State<Arc<MgmtState>>,
    Path((id, kind)): Path<(String, String)>,
    Query(asked): Query<ArtVersion>,
    who: AsProfile,
    caller: crate::seats::Caller,
    headers: axum::http::HeaderMap,
) -> Response {
    let Some(kind) = crate::library::ArtKind::parse(&kind) else {
        return api_error(StatusCode::NOT_FOUND, "unknown art kind");
    };
    let view = scoped!(who, st).view;
    // Any catalog id (manual, provider, claimed-store) serves its local file from here.
    // The proxy does not know which store the id belongs to.
    let looked = tokio::task::spawn_blocking(move || {
        let value = crate::library::library_art_value(&view, &id, kind);
        // The seat's art path is listed as it came, under the seat's version.
        let on_seat = value
            .as_deref()
            .and_then(|v| crate::library::seat_art_version(&id, kind, v));
        let version = on_seat
            .map(str::to_owned)
            .or_else(|| value.as_deref().map(crate::library::art_version));
        let listed = lists_asked_version(asked.v.as_deref(), version.as_deref());
        let own = |value: Option<&str>| {
            value
                .and_then(crate::library::resolve_art_bytes)
                .map(|art| tagged(art, listed))
        };
        if listed && let Some(art) = own(value.as_deref()) {
            return (Looked::Here(Some(art)), listed);
        }
        let looked = match ArtHost::of(&view, &id, kind, on_seat.is_some()) {
            // The host that listed the URL has the cover it names.
            Some(there) => Looked::There(Box::new(there), value.filter(|_| !listed)),
            None => Looked::Here(own(value.as_deref().filter(|_| !listed))),
        };
        (looked, listed)
    })
    .await;
    let Ok((looked, listed)) = looked else {
        return api_error(StatusCode::NOT_FOUND, "no art of that kind for this title");
    };
    let art = match looked {
        Looked::Here(art) => art,
        Looked::There(there, own) => {
            let turn = crate::seats::turn(there.host.clone(), caller).await;
            let asked = tokio::task::spawn_blocking(move || {
                let theirs = turn.and_then(|turn| there.fetch(&turn));
                theirs
                    .or_else(|| own.as_deref().and_then(crate::library::resolve_art_bytes))
                    .map(|art| tagged(art, listed))
            });
            asked.await.ok().flatten()
        }
    };
    let Some((bytes, ctype, etag)) = art else {
        return api_error(StatusCode::NOT_FOUND, "no art of that kind for this title");
    };
    let Some(etag) = etag else {
        let uncached = (header::CACHE_CONTROL, "no-store".to_string());
        return ([uncached, (header::CONTENT_TYPE, ctype)], bytes).into_response();
    };
    // A day of freshness keeps a shelf revisit off the network entirely.
    let etag = format!("\"{etag}\"");
    let cache = [
        (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
        (header::ETAG, etag.clone()),
    ];
    let sent = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    if not_modified(sent, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let [cc, et] = cache;
    ([cc, et, (header::CONTENT_TYPE, ctype)], bytes).into_response()
}

/// `?v=` of an art request.
#[derive(Deserialize)]
pub(crate) struct ArtVersion {
    v: Option<String>,
}

/// Whether this host lists the version an art request asked for; one that names none asks for
/// whatever is listed. `listed` is [`crate::library::art_version`] of the slot here.
pub(super) fn lists_asked_version(asked: Option<&str>, listed: Option<&str>) -> bool {
    asked.is_none_or(|v| listed == Some(v))
}

/// A cover's bytes, its content type, and its tag when this host lists the version asked for.
type Cover = (Vec<u8>, String, Option<String>);

/// The cover with its tag, the hash of its bytes, taken on the blocking pool that read them: a
/// replaced cover misses, an unchanged one revalidates for free. An unlisted cover has none.
fn tagged((bytes, ctype): (Vec<u8>, String), listed: bool) -> Cover {
    let etag = listed.then(|| hex::encode(&Sha256::digest(&bytes)[..16]));
    (bytes, ctype, etag)
}

/// Where a cover comes from: this host's own copy, or the host that keeps it.
enum Looked {
    /// This host's own cover, or none anywhere.
    Here(Option<Cover>),
    /// That host's, then this host's own art value when it has one.
    There(Box<ArtHost>, Option<String>),
}

/// The host that keeps a cover this host can't read, and its ledger row.
struct ArtHost {
    host: crate::seats::hosts::Target,
    row: pf_seats::Seat,
    /// The cover's path under `/api/v1/`.
    path: String,
    /// The profile the owner's host answers for first.
    profile: Option<String>,
}

impl ArtHost {
    /// A profile's own title keeps its cover on its seat's disk, and that seat's host serves it.
    /// The door's library is a copy of the owner's, whose covers sit in the owner's home where
    /// the door can't read: the owner's host serves them, as the view's profile sees them, else
    /// as the box's. `None` for a view with no seat, off a door, and for a title the door doesn't
    /// list. Asks the ledger alone. Blocking.
    fn of(
        view: &crate::library::View,
        id: &str,
        kind: crate::library::ArtKind,
        on_seat: bool,
    ) -> Option<ArtHost> {
        let path = format!("library/art/{}/{}", path_segment(id), kind.name());
        if on_seat {
            let seat = format!("{:032x}", view.reach.seat?);
            let row = crate::seats::recent_ledger().seat(&seat)?.0.clone();
            let host = crate::seats::hosts::Target::Seat(seat);
            return Some(ArtHost {
                host,
                row,
                path,
                profile: None,
            });
        }
        if !pf_paths::seat::role().is_door() {
            return None;
        }
        crate::library::entry_for_library_id(id)?;
        let row = crate::seats::recent_ledger()
            .owner()
            .ok()
            .flatten()?
            .clone();
        Some(ArtHost {
            host: crate::seats::hosts::Target::Owner,
            row,
            path,
            profile: view.layer().map(str::to_owned),
        })
    }

    /// The cover, asked on `turn`. A seat is another account, so its answer is typed by its
    /// bytes, never by its header. `None` while that host is down; a cover never starts a
    /// session. Blocking.
    fn fetch(&self, turn: &crate::seats::Turn) -> Option<(Vec<u8>, String)> {
        let ask = |path: String| image_from(&self.row, path, turn);
        if let crate::seats::hosts::Target::Seat(_) = self.host {
            return crate::library::checked_art(ask(self.path.clone())?.0);
        }
        let profile = self.profile.as_deref();
        profile
            .and_then(|p| ask(format!("{}?as={}", self.path, path_segment(p))))
            .or_else(|| ask(self.path.clone()))
    }
}

/// The image `seat`'s host answers `path` with, read no further than the art store's cap on one
/// cover; `None` for any other answer. Blocking.
fn image_from(
    seat: &pf_seats::Seat,
    path: String,
    turn: &crate::seats::Turn,
) -> Option<(Vec<u8>, String)> {
    let call = crate::seats::hosts::Forwarded::get(path);
    match crate::seats::forward_in(seat, call, turn, crate::library::MAX_ART_BYTES)? {
        crate::seats::hosts::Answer::Reply(200, Some(ctype), bytes)
            if ctype.starts_with("image/") =>
        {
            Some((bytes, ctype))
        }
        _ => None,
    }
}

/// `s` as one path segment: unreserved characters, `:` and `@` stay, every other byte is
/// percent-encoded.
pub(crate) fn path_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' | b'@' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Whether an `If-None-Match` value names `etag`: a list, `*`, or a weak `W/` form of it.
pub(super) fn not_modified(if_none_match: Option<&str>, etag: &str) -> bool {
    if_none_match.is_some_and(|v| {
        v.split(',')
            .map(|t| t.trim().trim_start_matches("W/"))
            .any(|t| t == "*" || t == etag)
    })
}

#[cfg(test)]
mod tests {
    use super::{lists_asked_version, not_modified, path_segment};

    /// A cover is cached only under the version this host lists it at.
    #[test]
    fn only_the_listed_version_is_cached() {
        assert!(lists_asked_version(None, Some("aa")), "no version asked");
        assert!(lists_asked_version(Some("aa"), Some("aa")));
        assert!(!lists_asked_version(Some("bb"), Some("aa")), "a newer URL");
        assert!(!lists_asked_version(Some("bb"), None), "no cover here");
    }

    /// A library id reaches the owner's host as the one segment it is on the door.
    #[test]
    fn a_library_id_stays_one_path_segment() {
        assert_eq!(path_segment("steam:570"), "steam:570");
        assert_eq!(path_segment("heroic:a b/c?d"), "heroic:a%20b%2Fc%3Fd");
        assert_eq!(path_segment("rom:é"), "rom:%C3%A9");
    }

    #[test]
    fn if_none_match_forms() {
        let tag = "\"abc\"";
        assert!(not_modified(Some("\"abc\""), tag));
        assert!(not_modified(Some("\"x\", \"abc\""), tag));
        assert!(not_modified(Some("W/\"abc\""), tag));
        assert!(not_modified(Some("*"), tag));
        assert!(!not_modified(Some("\"abd\""), tag));
        assert!(
            !not_modified(Some("abc"), tag),
            "an unquoted tag is not ours"
        );
        assert!(!not_modified(None, tag));
    }
}

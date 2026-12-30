//! The door's rule for who answers a request. The door opens no device, encodes nothing and
//! runs no plugin: it pairs, places and keeps the box's files. Everything else is a host that
//! streams. So the door answers only what [`DOOR`] names and passes every other admin call to
//! the owner's host; a device's call about its own play goes, as that device, to the host
//! [`DEVICE`] names. `mgmt::tests::routes` holds the tables against the API document.
//!
//! A Windows box has no door: its own host streams, runs the plugins and keeps the files, and
//! only a seat's play is elsewhere. There the calls [`DEVICE`] sends to a seat are passed on,
//! and this host answers every other one.

use super::auth::{AuthLane, Loopback, PairedDevice};
use super::shared::*;
use crate::seats::hosts::{Answer, Forwarded, Seats, Target};
use crate::seats::Caller;
use axum::extract::Request;
use axum::http::{header, Method};
use axum::middleware::Next;

/// Which host answers a call on the door.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The door: the box's own files, pairing, placement, power, and what it merges itself.
    Door,
    /// The owner's host, which streams and runs the plugins.
    Forward,
}

/// The door's own routes, as `(method, template)`; `*` is any method, a trailing `/*` any
/// depth. A route this never names is the owner's host's.
pub(crate) const DOOR: &[(&str, &str)] = &[
    // Open routes: a credential is proven here, or none is needed.
    ("*", "health"),
    ("*", "webtransport"),
    ("*", "auth/device/*"),
    // A person's session is their seat host's: the door opens and checks none.
    ("*", "auth/person/*"),
    ("*", "local/summary"),
    // The door merges these with the owner's host's.
    ("GET", "host"),
    ("GET", "host/settings"),
    ("PATCH", "host/settings"),
    ("GET", "status"),
    ("GET", "diagnostics"),
    ("POST", "diagnostics/refresh"),
    ("GET", "diagnostics/export"),
    // Pairing, placement and the box's files.
    ("*", "native/*"),
    ("*", "invites"),
    ("*", "invites/*"),
    ("*", "profiles"),
    ("*", "profiles/*"),
    // Power is the box's; the door restarts the owner's host with its own.
    ("*", "actions"),
    ("*", "actions/*"),
    ("*", "update/*"),
    ("*", "client-logs"),
    ("*", "client-logs/*"),
    ("GET", "logs"),
    // The door's bus, which carries the seats' events too.
    ("GET", "events"),
    ("POST", "events/relay"),
    // The box's library copy, which every client reads; its writes are the owner's.
    ("GET", "library"),
    ("GET", "library/page"),
    ("GET", "library/changes"),
    ("GET", "library/art/*"),
];

/// Which host answers a device's call about its own play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    /// The seat it plays on.
    Seat,
    /// The owner's host, which runs the plugins.
    Owner,
    /// The owner's host for a call from this machine: the box's own screen plays there.
    /// [`Side::Seat`] for any other call.
    Desk,
}

/// Routes a device may call about its own play, and the host each goes to as that device: its
/// game, its screen and the compositors on its seat; its installs on the owner's host, whose
/// plugins download into the box's shared game files, a person's routes there too, which write
/// the library, and a launch on the box's own screen, which that host plays.
/// `mgmt::tests::routes` holds every other device route to the door.
pub(crate) const DEVICE: &[(&str, &str, Side)] = &[
    ("POST", "game/end", Side::Desk),
    ("POST", "game/launch", Side::Owner),
    ("POST", "library/install/*", Side::Owner),
    ("DELETE", "library/install/*", Side::Owner),
    ("PUT", "library/hidden/*", Side::Owner),
    ("PUT", "library/overrides/games/*", Side::Owner),
    ("PUT", "library/overrides/sources/*", Side::Owner),
    ("PUT", "library/scanners/*", Side::Owner),
    ("PUT", "session/settings", Side::Owner),
    ("DELETE", "session/settings", Side::Owner),
    ("GET", "display/targets", Side::Seat),
    ("PUT", "display/clients/*", Side::Seat),
    ("GET", "compositors", Side::Seat),
];

/// Answers that never end: a tail the console keeps open.
const STREAMS: &[&str] = &["events", "session/*/pads"];

/// `template` against `rest`, both without a leading slash. `*` alone at the end matches any
/// depth; elsewhere exactly one segment.
pub(crate) fn template_matches(template: &str, rest: &str) -> bool {
    let mut want = template.split('/').peekable();
    let mut got = rest.split('/');
    loop {
        match (want.next(), got.next()) {
            (None, None) => return true,
            (Some("*"), Some(_)) if want.peek().is_none() => return true,
            (Some("*"), Some(_)) => {}
            (Some(w), Some(g)) if w == g => {}
            _ => return false,
        }
    }
}

fn listed(table: &[(&str, &str)], method: &Method, rest: &str) -> bool {
    table
        .iter()
        .any(|(m, t)| (*m == "*" || *m == method.as_str()) && template_matches(t, rest))
}

/// A path segment that is a dot, however spelled: the door never passes one on.
fn has_dot_segment(rest: &str) -> bool {
    rest.split('/').any(|s| {
        let s = s.to_ascii_lowercase().replace("%2e", ".");
        s == "." || s == ".."
    })
}

/// Who answers `method` `rest` (the path under `/api/v1/`) on the door's admin lane.
pub(crate) fn classify(method: &Method, rest: &str) -> Verdict {
    if has_dot_segment(rest) || listed(DOOR, method, rest) {
        Verdict::Door
    } else {
        Verdict::Forward
    }
}

/// The host a device's call to `method` `rest` goes to, when it is about its own play.
pub(crate) fn device_route(method: &Method, rest: &str) -> Option<Side> {
    if has_dot_segment(rest) {
        return None;
    }
    DEVICE
        .iter()
        .find(|(m, t, _)| *m == method.as_str() && template_matches(t, rest))
        .map(|(_, _, side)| *side)
}

/// Whether `rest` is a tail, to hand over as it arrives.
pub(crate) fn tail(rest: &str) -> bool {
    STREAMS.iter().any(|t| template_matches(t, rest))
}

impl Forwarded {
    /// The request a seat host gets for this call at `uri`: `authorization`, the body's type, and
    /// the door's word on the device, its call from this machine and its person. Built from
    /// these fields alone, so no header of the caller's own passes.
    pub(crate) fn request(
        self,
        uri: String,
        authorization: &str,
    ) -> axum::http::Result<axum::http::Request<Vec<u8>>> {
        let mut req = axum::http::Request::builder()
            .method(self.method.as_str())
            .uri(uri)
            .header(header::AUTHORIZATION, authorization);
        if let Some(ct) = &self.content_type {
            req = req.header(header::CONTENT_TYPE, ct);
        }
        if let Some(fp) = &self.device {
            req = req.header(super::auth::VOUCH_HEADER, fp);
            if self.local {
                req = req.header(super::auth::LOOPBACK_HEADER, "1");
            }
        }
        if let Some(id) = &self.person {
            req = req.header(super::person::VOUCH_HEADER, id);
        }
        req.body(self.body)
    }
}

/// `call` on `target` for `caller`, off the async workers, once a turn for that host comes:
/// [`Answer::Down`] when none does. The blocking call owns the turn.
pub(crate) async fn call_seat(
    seats: Arc<dyn Seats>,
    target: Target,
    caller: Caller,
    call: Forwarded,
) -> Answer {
    let Some(turn) = crate::seats::turn(target.clone(), caller).await else {
        return Answer::Down;
    };
    tokio::task::spawn_blocking(move || seats.call(&target, call, &turn))
        .await
        .unwrap_or(Answer::Down)
}

impl Caller {
    /// Who a request is from, as [`super::auth::require_auth`] stamped it. An open route's call
    /// waits with the operator's: none of those reaches a seat host.
    pub(crate) fn of(ext: &axum::http::Extensions) -> Caller {
        let named = |name: Option<&String>| name.cloned().unwrap_or_default();
        match ext.get::<AuthLane>() {
            Some(AuthLane::Cert) => Caller::Device(named(ext.get::<PairedDevice>().map(|d| &d.0))),
            Some(AuthLane::PersonVouched) => {
                Caller::Person(named(ext.get::<super::person::Vouched>().map(|v| &v.0)))
            }
            Some(AuthLane::Person) => {
                let of = ext.get::<super::person_session::PersonOf>();
                Caller::Person(named(of.map(|of| &of.profile)))
            }
            Some(AuthLane::Plugin) => {
                let id = ext.get::<super::auth::PluginIdentity>();
                Caller::Plugin(named(id.map(|p| &p.0)))
            }
            Some(AuthLane::Admin | AuthLane::Public) | None => Caller::Admin,
        }
    }
}

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Caller {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Caller::of(&parts.extensions))
    }
}

impl MgmtState {
    /// `call` on `target` for the operator ([`call_seat`]). [`Answer::NoSeat`] off a door.
    pub(crate) async fn seat_call(&self, target: Target, call: Forwarded) -> Answer {
        let Some(seats) = self.door.clone() else {
            return Answer::NoSeat;
        };
        call_seat(seats, target, Caller::Admin, call).await
    }

    /// The owner's host's answer to a buffered `method` `target`. `start` as [`Forwarded::start`].
    pub(crate) async fn owner_call(
        &self,
        method: &str,
        target: &str,
        body: Option<Vec<u8>>,
        start: bool,
    ) -> Answer {
        let json = body.is_some().then(|| "application/json".to_string());
        self.seat_call(
            Target::Owner,
            Forwarded {
                method: method.into(),
                target: target.into(),
                content_type: json,
                body: body.unwrap_or_default(),
                device: None,
                person: None,
                local: false,
                stream: false,
                start,
            },
        )
        .await
    }

    /// The seats this host reaches: a door's, or those of a box that streams itself.
    pub(crate) fn seats(&self) -> Option<Arc<dyn Seats>> {
        self.door.clone().or_else(|| self.box_seats.clone())
    }

    /// The seats as this host sees them, off the async workers. Empty where it reaches none.
    pub(crate) async fn seats_snapshot(&self) -> Arc<crate::seats::Snapshot> {
        let Some(seats) = self.seats() else {
            return Arc::default();
        };
        tokio::task::spawn_blocking(move || seats.snapshot())
            .await
            .unwrap_or_default()
    }
}

impl Answer {
    /// The answer as the caller reads it. A seat host's content type passes as it came: the
    /// console serves a plugin's page on the plugin origin, and nothing else is a page.
    pub(crate) fn into_response(self) -> Response {
        let with_type = |mut resp: Response, content_type: Option<String>| {
            if let Some(value) = content_type.and_then(|c| header::HeaderValue::from_str(&c).ok()) {
                resp.headers_mut().insert(header::CONTENT_TYPE, value);
            }
            resp
        };
        let status = |code: u16| StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
        match self {
            Answer::Reply(code, content_type, bytes) => {
                with_type((status(code), bytes).into_response(), content_type)
            }
            Answer::Stream(code, content_type, body) => {
                with_type((status(code), body).into_response(), content_type)
            }
            Answer::Starting => {
                api_error_coded(StatusCode::SERVICE_UNAVAILABLE, "seat_session_starting")
            }
            Answer::Down | Answer::NoSeat => {
                api_error_coded(StatusCode::BAD_GATEWAY, "seat_host_no_answer")
            }
        }
    }
}

/// axum's default request limit: a policy, a hook list, a PIN, a plugin page's form.
const BODY_LIMIT: usize = 2 * 1024 * 1024;

/// Where a device's own call goes.
#[derive(Debug, PartialEq, Eq)]
enum Reach {
    Seat(String),
    /// No seat: the host that was asked answers.
    Here,
    /// The call names a profile that plays on none of the device's seats.
    Refused,
}

/// A call that names no profile reaches the seat of the device's newest redirect while that
/// record lives, else its own profile's row in the `ledger` while it opens that profile with
/// nothing asked, else the door. A call that names a profile (`named`, the `as` query) reaches
/// that profile's row when it is that seat or the seat of another of the device's records in
/// `sent`, and is refused otherwise: a name only picks among the device's own seats. What a seat
/// host lists never decides it: the player on a seat controls that host. A device reaches a
/// person's own Linux account only through `sent`, by unlocking it.
///
/// Without a door the box plays too: an unnamed call stays here while the device plays here
/// ([`plays_here`]), and so does a call that names a profile with no seat, or whose seat the
/// supervisor doesn't list, as while seats are off.
fn device_seat(
    st: &MgmtState,
    ledger: &crate::seats::Snapshot,
    sent: Vec<crate::seats::sent::Sent>,
    fp: &str,
    named: Option<&str>,
    side: Side,
) -> Reach {
    let newest = sent.iter().find(|s| !s.superseded).map(|s| s.seat.clone());
    let unnamed = newest.or_else(|| opened_seat(st, ledger, fp));
    let door = st.door.is_some();
    let Some(named) = named else {
        return match unnamed {
            Some(seat) if door || !plays_here(fp, side) => Reach::Seat(seat),
            _ => Reach::Here,
        };
    };
    let profile = st.app.profiles.get().and_then(|p| p.get(named));
    let row = profile.and_then(|p| ledger.row_of(&p.os_account).map(str::to_string));
    match row {
        Some(row) if unnamed.as_ref() == Some(&row) || sent.iter().any(|s| s.seat == row) => {
            Reach::Seat(row)
        }
        // The seat of another device's play.
        Some(row) if ledger.seat(&row).is_some() => Reach::Refused,
        _ if door => Reach::Refused,
        _ => Reach::Here,
    }
}

/// Whether the box itself placed `fp` on `seat`: one of its redirect records says so, or the
/// profile that `fp` opens with nothing asked plays there.
pub(super) fn placed_on(
    st: &MgmtState,
    ledger: &crate::seats::Snapshot,
    fp: &str,
    seat: &str,
) -> bool {
    let sent = st.seats().map(|s| s.sent_to(fp)).unwrap_or_default();
    sent.iter().any(|s| s.seat == seat) || opened_seat(st, ledger, fp).as_deref() == Some(seat)
}

/// [`device_seat`], by the ledger and the device's redirect records as they are now.
async fn reach(
    st: &MgmtState,
    seats: &Arc<dyn Seats>,
    fp: &str,
    named: Option<&str>,
    side: Side,
) -> Reach {
    let (ledger, sent) = {
        let (seats, fp) = (seats.clone(), fp.to_string());
        tokio::task::spawn_blocking(move || (seats.recent_ledger(), seats.sent_to(&fp)))
            .await
            .unwrap_or_default()
    };
    device_seat(st, &ledger, sent, fp, named, side)
}

/// On a door, the answer of the host whose seat `fp` plays on to `method` `rest`, asked as that
/// device. `None` where this host answers: no door, no device or a device with no seat. A seat
/// that sleeps is not woken.
pub(super) async fn ask_its_seat(
    st: &MgmtState,
    fp: Option<&str>,
    method: &str,
    rest: String,
) -> Option<Answer> {
    let (seats, fp) = (st.door.clone()?, fp?);
    let Reach::Seat(seat) = reach(st, &seats, fp, None, Side::Seat).await else {
        return None;
    };
    let call = Forwarded {
        method: method.into(),
        device: Some(fp.into()),
        ..Forwarded::get(rest)
    };
    let caller = Caller::Device(fp.into());
    Some(call_seat(seats, Target::Seat(seat), caller, call).await)
}

/// Whether a call of `fp` for `side` is about its play on this host: a game it launched here for
/// a `game/end` ([`Side::Desk`]), else a live session here.
fn plays_here(fp: &str, side: Side) -> bool {
    use crate::session_status::{games, is_client, pads, snapshot};
    if side == Side::Desk {
        return games()
            .iter()
            .any(|g| crate::gamelease::launched_by(g.launched_by.as_deref(), Some(fp)));
    }
    snapshot().iter().any(|s| is_client(&s.client, fp)) || pads::held_by(fp)
}

/// The paired device `req` comes from.
fn device_of(req: &Request) -> Option<axum::Extension<PairedDevice>> {
    let device = req.extensions().get::<PairedDevice>().cloned();
    device.map(axum::Extension)
}

/// Whether a device's call for `side` is the owner's host's; `local` for one from this machine.
fn for_owner(side: Side, local: bool) -> bool {
    side == Side::Owner || (side == Side::Desk && local)
}

/// The row of the profile `fp` opens with nothing asked, unless that row is a person's own
/// account.
fn opened_seat(st: &MgmtState, ledger: &crate::seats::Snapshot, fp: &str) -> Option<String> {
    let profiles = st.app.profiles.get()?;
    let profile = profiles.resolve(Some(fp), None).ok()?;
    if ledger.person_row(&profile.os_account).is_some()
        || profiles.opens(&profile.id, Some(fp)) != crate::profiles::Opens::Yes
    {
        return None;
    }
    ledger.row_of(&profile.os_account).map(str::to_string)
}

/// On a door: an admin call the door does not answer itself goes to the owner's host, and a
/// device's call about its own play to the host [`device_route`] names, carrying the device and
/// whether it called from this machine, so that host answers as it would the device. A call for
/// the device's seat goes to the seat [`device_seat`] picks by the profile it names. A person's
/// call carries the profile the door found the device is the person of, and any other is
/// refused here. A person session goes to the owner's host as its profile, with no device,
/// where the admin call would. A device's or a person session's read wakes no seat. Each call
/// waits for its caller's turn on that host ([`call_seat`]). Every other lane is answered here.
///
/// On a box with seats and no door, only a device's call for its seat leaves this host. Any
/// other host answers everything itself.
pub(crate) async fn pass_on(
    State(st): State<Arc<MgmtState>>,
    req: Request,
    next: Next,
) -> Response {
    let Some(seats) = st.seats() else {
        return next.run(req).await;
    };
    let door = st.door.is_some();
    let lane = req.extensions().get::<AuthLane>().copied();
    let rest = req
        .uri()
        .path()
        .strip_prefix("/api/v1/")
        .unwrap_or_default()
        .to_string();
    // `require_auth`'s loopback verdict for this call, stamped on the device lane alone.
    let local = req.extensions().get::<Loopback>().is_some_and(|l| l.0);
    let caller = Caller::of(req.extensions());
    let mut person = None;
    let target = match (lane, device_route(req.method(), &rest)) {
        (Some(AuthLane::Admin), _) if door && classify(req.method(), &rest) == Verdict::Forward => {
            Target::Owner
        }
        // A person session its seat host vouched for: the owner's host writes the library.
        (Some(AuthLane::PersonVouched), _)
            if door && classify(req.method(), &rest) == Verdict::Forward =>
        {
            person = req
                .extensions()
                .get::<super::person::Vouched>()
                .map(|v| v.0.clone());
            Target::Owner
        }
        // The owner's host is this one where there is no door.
        (Some(AuthLane::Cert), Some(side)) if door || !for_owner(side, local) => {
            let Some(PairedDevice(fp)) = req.extensions().get::<PairedDevice>().cloned() else {
                return next.run(req).await;
            };
            let method = req.method().as_str();
            let named = super::person::named(req.uri());
            if super::person::person_route(method, req.uri().path()) {
                match super::person::check(&st, named.as_deref(), &fp, None).await {
                    Ok(id) => person = Some(id),
                    Err(refused) => return refused,
                }
            }
            if for_owner(side, local) {
                Target::Owner
            } else {
                match reach(&st, &seats, &fp, named.as_deref(), side).await {
                    Reach::Seat(id) => Target::Seat(id),
                    Reach::Here => return next.run(req).await,
                    Reach::Refused => return super::person::refused(),
                }
            }
        }
        _ => return next.run(req).await,
    };
    // The owner's host removes the files and can't see who plays on another seat.
    if let (&Method::DELETE, Some(id), Some(lane)) =
        (req.method(), rest.strip_prefix("library/install/"), lane)
        && super::downloads::manages(&st, lane, device_of(&req).as_ref())
    {
        let id = crate::webtransport::mgmt::percent_decode(id);
        if let Some(refused) = super::downloads::played_on_a_seat(&st, &id).await {
            return refused;
        }
    }
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return api_error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    };
    let call = Forwarded {
        method: parts.method.as_str().to_string(),
        target: parts
            .uri
            .path_and_query()
            .and_then(|p| p.as_str().strip_prefix("/api/v1/"))
            .unwrap_or_default()
            .to_string(),
        content_type: parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string),
        body: bytes.to_vec(),
        device: parts.extensions.get::<PairedDevice>().map(|d| d.0.clone()),
        person,
        local,
        stream: tail(&rest),
        start: !matches!(lane, Some(AuthLane::Cert | AuthLane::PersonVouched))
            || parts.method != Method::GET,
    };
    let to_owner = target == Target::Owner;
    match call_seat(seats, target, caller, call).await {
        // A running door always has an owner row; its own files are no stand-in for the owner's.
        Answer::NoSeat if to_owner => no_owner(StatusCode::SERVICE_UNAVAILABLE),
        Answer::NoSeat => next.run(Request::from_parts(parts, bytes.into())).await,
        answer => answer.into_response(),
    }
}

/// A door with no owner row: the switch that made the door made none, or one was removed.
pub(crate) fn no_owner(status: StatusCode) -> Response {
    api_error_coded(status, "door_no_owner")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each lane maps to its own caller, so a device never spends the operator's turns.
    #[test]
    fn each_lane_is_its_own_caller() {
        let of = |lane: Option<AuthLane>, stamp: &dyn Fn(&mut axum::http::Extensions)| {
            let mut ext = axum::http::Extensions::new();
            if let Some(lane) = lane {
                ext.insert(lane);
            }
            stamp(&mut ext);
            Caller::of(&ext)
        };
        let fp = |e: &mut axum::http::Extensions| {
            e.insert(PairedDevice("c0ffee".into()));
        };
        let vouched = |e: &mut axum::http::Extensions| {
            e.insert(super::super::person::Vouched("anna".into()));
        };
        let session = |e: &mut axum::http::Extensions| {
            e.insert(super::super::person_session::PersonOf {
                profile: "ben".into(),
            });
        };
        let plugin = |e: &mut axum::http::Extensions| {
            e.insert(super::super::auth::PluginIdentity("steam".into()));
        };
        let none = |_: &mut axum::http::Extensions| {};
        assert_eq!(
            of(Some(AuthLane::Cert), &fp),
            Caller::Device("c0ffee".into())
        );
        assert_eq!(
            of(Some(AuthLane::PersonVouched), &vouched),
            Caller::Person("anna".into())
        );
        assert_eq!(
            of(Some(AuthLane::Person), &session),
            Caller::Person("ben".into())
        );
        assert_eq!(
            of(Some(AuthLane::Plugin), &plugin),
            Caller::Plugin("steam".into())
        );
        assert_eq!(of(Some(AuthLane::Admin), &fp), Caller::Admin);
        assert_eq!(of(None, &fp), Caller::Admin);
        assert_eq!(of(None, &none), Caller::Admin);
    }

    /// The door keeps pairing, placement, power and the box's files, and passes the rest on.
    #[test]
    fn the_door_answers_its_own_routes_and_passes_the_rest_on() {
        let get = |rest| classify(&Method::GET, rest);
        let put = |rest| classify(&Method::PUT, rest);
        for own in [
            "native/clients",
            "profiles/a/proxy/library",
            "actions/host.restart",
            "status",
            "diagnostics",
            "library",
            "library/art/steam:570/cover",
        ] {
            assert_eq!(get(own), Verdict::Door, "{own}");
        }
        for owner in [
            "gpus",
            "display/settings",
            "display/clients/abc",
            "hooks",
            "plugins",
            "plugins/steam/ui-credential",
            "plugins/steam/ui/index.html",
            "session/last",
            "library/scanners",
            "store/catalog",
        ] {
            assert_eq!(get(owner), Verdict::Forward, "{owner}");
        }
        assert_eq!(put("library/hidden/x"), Verdict::Forward);
        assert_eq!(
            put("host/settings"),
            Verdict::Forward,
            "PUT is no door method"
        );
        assert_eq!(classify(&Method::PATCH, "host/settings"), Verdict::Door);
        // A dot segment never leaves the door, however it is spelled.
        assert_eq!(get("plugins/steam/ui/../../native/clients"), Verdict::Door);
        assert_eq!(get("plugins/steam/ui/%2E%2e/x"), Verdict::Door);
    }

    /// A device's game goes to its seat, or from this machine to the box's own screen; a launch
    /// there and its installs go to the owner's host; its reads of the box stay on the door.
    #[test]
    fn a_device_s_own_play_has_its_host() {
        let route = |method, rest| device_route(&method, rest);
        assert_eq!(route(Method::POST, "game/end"), Some(Side::Desk));
        assert_eq!(route(Method::POST, "game/launch"), Some(Side::Owner));
        assert_eq!(route(Method::GET, "display/targets"), Some(Side::Seat));
        for rest in [
            "library/install/steam:570",
            "library/install/steam:570/pause",
        ] {
            assert_eq!(route(Method::POST, rest), Some(Side::Owner), "{rest}");
        }
        let remove = route(Method::DELETE, "library/install/steam:570");
        assert_eq!(remove, Some(Side::Owner));
        assert_eq!(route(Method::POST, "library/install/%2e%2e/x"), None);
        assert_eq!(route(Method::GET, "status"), None);
        assert_eq!(route(Method::GET, "library"), None);
        assert_eq!(route(Method::POST, "actions/power.sleep"), None);
    }

    #[test]
    fn tails_are_streamed() {
        assert!(tail("events"));
        assert!(tail("session/7/pads"));
        assert!(!tail("session/7"));
        assert!(!tail("stats/capture/live"));
    }
}

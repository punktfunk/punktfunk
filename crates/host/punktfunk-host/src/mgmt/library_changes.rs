//! `GET /api/v1/library/changes`: when the library this host serves changes, as Server-Sent
//! Events a paired device may read. The bus names other devices, so this route sends frames of
//! its own, one per `library.changed` the host raised for its own library
//! ([`crate::events::HostEvent::own_library_change`]), and nothing else from the bus.
//!
//! Every frame's `id:` is a seq. Resume with `?since=`: the management tunnel passes no
//! `Last-Event-ID`. `event: live` closes the catch-up with the newest seq. `event: dropped`
//! answers a cursor older than the ring or newer than any seq this bus issued (a boot whose
//! clock ran behind); the reader fetches the library again.

use super::auth::{bearer_of, AuthLane, PairedDevice};
use super::shared::*;
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Extension;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::broadcast;

/// Device streams on the box, a budget apart from the operator's ([`super::events`]).
const DEVICE_STREAMS: usize = 16;
/// Streams one device may hold: a client and the console it opens, each with a reconnect
/// beside the stream the host has not yet seen end.
const PER_DEVICE: usize = 4;
/// How often a device's stream re-reads the pairing, beside the access watch.
const STANDING_CHECK: Duration = Duration::from_secs(15);

/// Streams held per device fingerprint.
static DEVICES: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// One device's share of [`DEVICE_STREAMS`], given back on drop.
struct DeviceSlot(String);

impl DeviceSlot {
    fn take(fp: &str) -> Option<DeviceSlot> {
        let mut held = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
        let mine = held.get(fp).copied().unwrap_or(0);
        if held.values().sum::<usize>() >= DEVICE_STREAMS || mine >= PER_DEVICE {
            return None;
        }
        held.insert(fp.to_string(), mine + 1);
        Some(DeviceSlot(fp.to_string()))
    }
}

impl Drop for DeviceSlot {
    fn drop(&mut self) {
        let mut held = DEVICES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = held.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.0);
            }
        }
    }
}

/// What a stream holds of the box's budget, given back when the stream ends.
enum Slot {
    Operator { _held: super::events::StreamSlot },
    Device { _held: DeviceSlot },
}

/// One frame's payload: the seq it carries in `id:` too.
#[derive(Serialize, ToSchema)]
pub(crate) struct LibraryChange {
    /// The event's seq. Hand back the last one seen as `since`.
    seq: u64,
}

#[derive(Deserialize)]
pub(crate) struct ChangesQuery {
    since: Option<u64>,
}

fn frame(event: &'static str, seq: u64) -> Event {
    let data = serde_json::to_string(&LibraryChange { seq }).unwrap_or_default();
    Event::default().id(seq.to_string()).event(event).data(data)
}

/// Resolves once the device behind a stream may no longer read it: unpaired, past its access
/// deadline, or proven by a browser token that has lapsed.
async fn standing(st: Arc<MgmtState>, fp: String, token: Option<String>) {
    let Some(native) = st.native.clone() else {
        return;
    };
    let mut access = native.subscribe(&fp);
    loop {
        let now_state = *access.borrow_and_update();
        let now = crate::clock::unix_secs();
        if now_state.revoked || now_state.deadline_unix.is_some_and(|d| now >= d) {
            return;
        }
        let wait = now_state.deadline_unix.map_or(STANDING_CHECK, |d| {
            Duration::from_secs(u64::try_from(d - now).unwrap_or(0)).min(STANDING_CHECK)
        });
        tokio::select! {
            () = tokio::time::sleep(wait) => {
                let lapsed = token.as_deref().is_some_and(|t| st.device_auth.device_for(t).is_none());
                if lapsed || native.effective(&fp, crate::clock::unix_secs()).is_none() {
                    return;
                }
            }
            changed = access.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

/// Resolves when the device loses its standing ([`standing`]).
type Lost = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A stream's state between frames. Dropping it gives the slot back.
struct Tail {
    pending: VecDeque<Event>,
    rx: broadcast::Receiver<crate::events::HostEvent>,
    /// A device's standing, and its fingerprint for the log line when it ends.
    standing: Option<(String, Lost)>,
    _slot: Slot,
}

/// Stream changes to this host's library (SSE)
///
/// One `library.changed` frame per change to the library this host serves, each with its seq as
/// `id:`. `event: live` follows the catch-up; `event: dropped` means the cursor is no longer
/// usable and the library must be fetched again. Pass the first library page's `event_seq` as
/// `since`. A paired device's stream ends when the device is unpaired or its access lapses.
#[utoipa::path(
    get,
    path = "/library/changes",
    tag = "library",
    operation_id = "streamLibraryChanges",
    params(
        ("since" = Option<u64>, Query, description = "Resume cursor: the `event_seq` of a library page, or the `id:` of the last frame received. Changes after it are sent first"),
    ),
    responses(
        (status = OK, description = "SSE stream; each frame's `data:` is one LibraryChange", body = LibraryChange, content_type = "text/event-stream"),
        (status = UNAUTHORIZED, description = "Missing or invalid bearer token", body = ApiError),
        (status = FORBIDDEN, description = "A lane that does not read library changes", body = ApiError),
        (status = SERVICE_UNAVAILABLE, description = "The stream cap is reached — retry shortly", body = ApiError),
    )
)]
pub(crate) async fn stream_library_changes(
    State(st): State<Arc<MgmtState>>,
    Extension(lane): Extension<AuthLane>,
    device: Option<Extension<PairedDevice>>,
    headers: HeaderMap,
    Query(q): Query<ChangesQuery>,
) -> Response {
    let (slot, standing) = match lane {
        AuthLane::Admin => match super::events::try_acquire_slot() {
            Some(slot) => (Slot::Operator { _held: slot }, None),
            None => return super::events::stream_cap_reached(),
        },
        AuthLane::Cert => {
            let Some(Extension(PairedDevice(fp))) = device else {
                return api_error(StatusCode::FORBIDDEN, "paired device lane without a device");
            };
            let Some(slot) = DeviceSlot::take(&fp) else {
                return api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "library change stream cap reached for this device — close one or retry",
                );
            };
            // A browser proves its pairing with a token that lapses on its own.
            let token = bearer_of(&headers)
                .filter(|t| st.device_auth.device_for(t).as_deref() == Some(fp.as_str()))
                .map(str::to_string);
            let lost: Lost = Box::pin(standing(st.clone(), fp.clone(), token));
            (Slot::Device { _held: slot }, Some((fp, lost)))
        }
        AuthLane::Plugin | AuthLane::Person | AuthLane::PersonVouched | AuthLane::Public => {
            return api_error(
                StatusCode::FORBIDDEN,
                "library changes are read by the operator and paired devices",
            );
        }
    };
    let since = q.since.unwrap_or(0);
    let sub = crate::events::bus().subscribe(since);
    let mut pending = VecDeque::new();
    if sub.dropped || since > sub.newest {
        pending.push_back(frame("dropped", sub.newest));
    }
    pending.extend(
        (sub.catch_up.iter())
            .filter(|ev| ev.own_library_change())
            .map(|ev| frame("library.changed", ev.seq)),
    );
    pending.push_back(frame("live", sub.newest));
    let tail = Tail {
        pending,
        rx: sub.rx,
        standing,
        _slot: slot,
    };
    let stream = futures_util::stream::unfold(tail, |mut t| async move {
        loop {
            if let Some(ev) = t.pending.pop_front() {
                return Some((Ok::<_, std::convert::Infallible>(ev), t));
            }
            let next = match &mut t.standing {
                Some((fp, lost)) => tokio::select! {
                    () = lost.as_mut() => {
                        tracing::info!(fingerprint = %fp, "library change stream ended: device no longer paired");
                        return None;
                    }
                    next = t.rx.recv() => next,
                },
                None => t.rx.recv().await,
            };
            match next {
                Ok(ev) if ev.own_library_change() => {
                    return Some((Ok(frame("library.changed", ev.seq)), t));
                }
                Ok(_) => {}
                // Lagged: this reader is dropped, and its reconnect reads the ring. Closed: the
                // host is going down.
                Err(_) => return None,
            }
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(super::events::KEEP_ALIVE))
        .into_response()
}

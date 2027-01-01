//! Profiles on a box: what `GET /api/v1/profiles/enumerate` lists, when a client shows the
//! picker, and which id its `ClientHello` carries (`design/profiles-and-seats.md` §10).
//!
//! [`picker_decision`] is the one rule every shell follows. `clients/shared/
//! profile-picker-vectors.json` pins it here, in Swift and in Kotlin. The saved pick is
//! [`crate::trust::KnownHost::profile`]: shown on the host card, never applied unseen. A desktop
//! shell's connect asks who plays through [`ask`], and reads the list again through [`relist`].

use crate::connect::HostTarget;
use crate::trust::KnownHost;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The pick a device saves for a box. Shown on the card, so it carries the name and the
/// picture's URL.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilePick {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    /// Host-relative URL of the picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// The player asked this device to remember the pick. The console applies only such a
    /// pick and asks otherwise; the other shells apply any saved pick.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remember: bool,
}

/// A seat profile's state right now. A word the host adds later reads as [`SeatState::Other`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatState {
    #[default]
    Ready,
    Starting,
    Stopped,
    Occupied,
    Unavailable,
    #[serde(other)]
    Other,
}

/// What a profile's seat is. A word the host adds later reads as [`SeatKind::Desktop`], and so
/// does a host that names none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatKind {
    /// The box's own session under another name. Only a door lists it, on the owner's seat.
    Shared,
    /// A desktop of its own, with its own host.
    #[default]
    #[serde(other)]
    Desktop,
}

impl SeatKind {
    fn is_desktop(&self) -> bool {
        *self == Self::Desktop
    }
}

/// Who has a seat's profile, as the host lists it for this device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InUse {
    /// `device` or `desk`. A word this build doesn't know asks nothing.
    pub by: Option<String>,
    /// Seconds since the seat's last input.
    pub last_used_s: Option<u64>,
    /// The host would let this device take the profile over.
    pub may_take: Option<bool>,
}

/// A profile's seat as the host lists it. Absent for one that plays on the box's own session,
/// except on a door, which lists a seat for every profile ([`SeatKind::Shared`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seat {
    pub state: SeatState,
    #[serde(skip_serializing_if = "SeatKind::is_desktop")]
    pub kind: SeatKind,
    /// Its own Windows account on the box's one console, not a host of its own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub take_turns: bool,
    /// The progress line while starting, or why while unavailable. The host's English until
    /// [`Self::worded`] puts this app's wording of [`Self::detail_id`] here.
    pub detail: Option<String>,
    /// The host message of `detail` (`seatline_*`), absent for the supervisor's own text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_id: Option<String>,
    /// The values of that message's placeholders, by name.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub detail_params: std::collections::BTreeMap<String, String>,
    /// The device playing on it while occupied.
    pub occupant: Option<String>,
    /// Its Steam has no account yet. `None` where the host can't tell.
    pub steam_sign_in: Option<bool>,
    /// Absent when nobody uses it, and on a host that doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_use: Option<Box<InUse>>,
}

/// What this device must send to open a profile on a person's own account or a locked one, as
/// `enumerate` says for it ([`crate::unlock`]). An old host omits it: [`UnlockNeed::None`]. A
/// word a later host adds reads as [`UnlockNeed::Password`], the prompt every client has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockNeed {
    #[default]
    None,
    /// A signature from this device's unlock key, else the account password.
    Key,
    /// The locked profile's PIN.
    Pin,
    /// A signature from this device's unlock key, else the locked profile's PIN.
    PinKey,
    #[serde(other)]
    Password,
}

impl UnlockNeed {
    /// The prompt asks for the profile's PIN, not an account password.
    pub fn pin(self) -> bool {
        matches!(self, UnlockNeed::Pin | UnlockNeed::PinKey)
    }
}

/// One row of `enumerate`. Every field defaults, so a host that adds one never fails the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListedProfile {
    pub id: String,
    pub display_name: String,
    /// `#RRGGBB` behind the initials.
    pub accent: Option<String>,
    /// Host-relative URL of the picture.
    pub avatar: Option<String>,
    pub owner: bool,
    pub seat: Option<Seat>,
    /// This device's old seat became this profile.
    pub legacy_seat: bool,
    /// What opens the profile from this device.
    pub unlock: UnlockNeed,
    /// This device may hide titles for this profile now ([`crate::hide`]). An old host omits it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub person: bool,
}

impl ListedProfile {
    /// Plays on a host of its own. A profile with no seat, a shared seat or a take-turns seat
    /// plays on the box's own host, which holds one session of this device.
    pub fn plays_apart(&self) -> bool {
        (self.seat.as_ref()).is_some_and(|s| s.kind == SeatKind::Desktop && !s.take_turns)
    }
}

impl Seat {
    /// The seat with its detail in this app's language when the host named the message; the
    /// host's English stands for an id this build does not know.
    pub fn worded(mut self) -> Self {
        if let Some(id) = &self.detail_id {
            let params: Vec<(&str, &str)> = self
                .detail_params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let english = self.detail.as_deref().unwrap_or_default();
            let said = crate::host_text::word(id, &params, english);
            self.detail = Some(said).filter(|s| !s.is_empty());
        }
        self
    }
}

impl ListedProfile {
    /// The row with its seat worded ([`Seat::worded`]).
    pub fn worded(mut self) -> Self {
        self.seat = self.seat.map(Seat::worded);
        self
    }

    pub fn pick(&self) -> ProfilePick {
        ProfilePick {
            id: self.id.clone(),
            display_name: self.display_name.clone(),
            avatar: self.avatar.clone(),
            remember: false,
        }
    }

    /// The one line under a picker card, if any (§10.2).
    pub fn note(&self) -> Option<String> {
        let seat = self.seat.as_ref()?;
        if seat.in_use.as_ref().and_then(|u| u.by.as_deref()) == Some("desk") {
            return Some(pf_l10n::client::profile_at_desk().into());
        }
        match seat.state {
            SeatState::Occupied => Some(match &seat.occupant {
                Some(device) => pf_l10n::client::profile_in_use_by(device),
                None => pf_l10n::client::profile_in_use().into(),
            }),
            SeatState::Starting => Some(
                seat.detail
                    .clone()
                    .unwrap_or_else(|| pf_l10n::client::profile_getting_ready().into()),
            ),
            SeatState::Unavailable => Some(
                seat.detail
                    .clone()
                    .unwrap_or_else(|| pf_l10n::client::profile_unavailable().into()),
            ),
            _ if seat.steam_sign_in == Some(true) => {
                Some(pf_l10n::client::profile_steam_sign_in().into())
            }
            _ => None,
        }
    }
}

/// Initials for a profile without a picture: the first letters of its first two words.
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// The profile `wanted` names in `listed`: its id, else its name in any case.
pub fn find<'a>(listed: &'a [ListedProfile], wanted: &str) -> Option<&'a ListedProfile> {
    listed.iter().find(|p| p.id == wanted).or_else(|| {
        let mut named = listed
            .iter()
            .filter(|p| p.display_name.eq_ignore_ascii_case(wanted));
        // Two profiles can't share a name, but a hand-edited file could: refuse to guess.
        named.next().filter(|_| named.next().is_none())
    })
}

/// What a client does before it dials.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    /// Show the picker; the connect waits for a pick.
    pub picker: bool,
    /// The id the `ClientHello` carries. `None` sends none.
    pub send: Option<String>,
    /// The name of a remembered profile the box no longer lists, for the picker's line.
    pub gone: Option<String>,
    /// The saved pick afterwards.
    pub remember: Option<ProfilePick>,
}

/// §10.1. `listed` is `None` for a box without profiles, and an empty list, with nothing to
/// pick, decides the same. `link` is a link's or a command's `as=`: it wins for this connect
/// and leaves the saved pick alone. A kept pick keeps its `remember`.
pub fn picker_decision(
    listed: Option<&[ListedProfile]>,
    remembered: Option<&ProfilePick>,
    link: Option<&str>,
) -> Decision {
    let Some(listed) = listed.filter(|l| !l.is_empty()) else {
        return Decision {
            send: link.map(str::to_string),
            remember: remembered.cloned(),
            ..Decision::default()
        };
    };
    let still = remembered.and_then(|r| {
        let p = listed.iter().find(|p| p.id == r.id)?;
        Some((
            p,
            ProfilePick {
                remember: r.remember,
                ..p.pick()
            },
        ))
    });
    let kept = || still.as_ref().map(|(_, pick)| pick.clone());
    if let Some(wanted) = link {
        return match find(listed, wanted) {
            Some(p) => Decision {
                send: Some(p.id.clone()),
                remember: kept(),
                ..Decision::default()
            },
            None => Decision {
                picker: true,
                remember: kept(),
                ..Decision::default()
            },
        };
    }
    if let [only] = listed {
        return Decision {
            send: Some(only.id.clone()),
            remember: kept(),
            ..Decision::default()
        };
    }
    if let Some((p, _)) = &still {
        return Decision {
            send: Some(p.id.clone()),
            remember: kept(),
            ..Decision::default()
        };
    }
    if remembered.is_none() {
        if let Some(p) = listed.iter().find(|p| p.legacy_seat) {
            return Decision {
                send: Some(p.id.clone()),
                remember: Some(p.pick()),
                ..Decision::default()
            };
        }
    }
    Decision {
        picker: true,
        gone: remembered.map(|r| r.display_name.clone()),
        ..Decision::default()
    }
}

/// Whether `row` can't start beside the sides that play on its host already, `in_use` the
/// profile each of those dialed as (`None`: it named none). A profile in use is taken. One that
/// plays apart ([`ListedProfile::plays_apart`]) is free otherwise; the others share the box's
/// own session, which a side that named none is taken to hold.
pub fn seat_taken(row: &ListedProfile, listed: &[ListedProfile], in_use: &[Option<&str>]) -> bool {
    if in_use.contains(&Some(row.id.as_str())) {
        return true;
    }
    let on_box = |id: &str| listed.iter().any(|p| p.id == id && !p.plays_apart());
    !row.plays_apart() && in_use.iter().any(|id| id.is_none_or(on_box))
}

/// Whether a host whose profiles are `listed` has a seat for this device beside the sides that
/// play on it already: a profile that is not taken ([`seat_taken`]). A host that lists nothing
/// has one place. A side picks again from the list either way: the door decides whether it
/// reaches the seat.
pub fn second_seat(listed: Option<&[ListedProfile]>, in_use: &[Option<&str>]) -> bool {
    let listed = listed.unwrap_or_default();
    listed.iter().any(|p| !seat_taken(p, listed, in_use))
}

/// The longest a desktop connect waits for the host's profile list. Past it, the connect dials
/// as a failed list would.
pub const ASK_BUDGET: Duration = Duration::from_secs(3);

/// What a connect does once it knows who plays on its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Dial as `send`; `None` names no profile. `row` is that profile's row in the host's list,
    /// whose seat and unlock come before the dial. Without a row the connect dials at once.
    Dial {
        send: Option<String>,
        row: Option<ListedProfile>,
    },
    /// Open the picker over `listed`. `gone` names a saved pick the host no longer lists.
    Pick {
        listed: Vec<ListedProfile>,
        gone: Option<String>,
    },
}

/// Whether a connect asks `record`'s host who plays. The host lists its profiles only to a
/// device it has paired; a host trusted on first use refuses this device the list, and one
/// with an invite has no address to ask at.
pub fn asks(record: Option<&KnownHost>) -> bool {
    record.is_some_and(KnownHost::answers)
}

/// Who plays on `record`'s host for one connect, and the saved pick afterwards. A host this
/// device isn't paired with dials with `link` alone. One the connect doesn't ask ([`asks`])
/// reads as one whose list failed. `fetch` reads the host's list, on a
/// desktop shell [`fetch_within`] with [`ASK_BUDGET`]. A list that came late or failed (`None`)
/// dials with `link`, else the saved pick, by its id. A list goes through [`picker_decision`].
/// `link` is a link's `as=`, for this connect only.
pub fn ask(
    record: Option<&KnownHost>,
    link: Option<&str>,
    fetch: impl FnOnce() -> Option<Option<Vec<ListedProfile>>>,
) -> (Ask, Option<ProfilePick>) {
    let saved = record.and_then(|h| h.profile.as_ref());
    if !record.is_some_and(|h| h.paired) {
        let send = link.map(str::to_string);
        return (Ask::Dial { send, row: None }, saved.cloned());
    }
    let Some(listed) = asks(record).then(fetch).flatten() else {
        let send = link
            .map(str::to_string)
            .or_else(|| saved.map(|p| p.id.clone()));
        return (Ask::Dial { send, row: None }, saved.cloned());
    };
    let d = picker_decision(listed.as_deref(), saved, link);
    let rows = listed.unwrap_or_default();
    if d.picker {
        let gone = d.gone;
        return (Ask::Pick { listed: rows, gone }, d.remember);
    }
    let row = rows
        .into_iter()
        .find(|p| Some(p.id.as_str()) == d.send.as_deref());
    (Ask::Dial { send: d.send, row }, d.remember)
}

/// What the host's list says of a profile it just refused a dial as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relisted {
    /// Still listed: one more dial, as this row.
    Listed(Box<ListedProfile>),
    /// No longer listed, or the host has no profiles now: the refusal stands, the pick goes.
    Gone,
    /// The list came late or failed, so the host can't say: the refusal stands, the pick stays.
    Unknown,
}

/// The host's list again, for profile `id`, by id or name ([`find`]). A seat host refuses a
/// stale seat's profile as unknown too, so a connect reads the list before it gives up.
/// `fetch` as for [`ask`].
pub fn relist(id: &str, fetch: impl FnOnce() -> Option<Option<Vec<ListedProfile>>>) -> Relisted {
    let Some(listed) = fetch() else {
        return Relisted::Unknown;
    };
    match find(&listed.unwrap_or_default(), id) {
        Some(row) => Relisted::Listed(Box::new(row.clone())),
        None => Relisted::Gone,
    }
}

/// Writes `pick` as the saved pick of the record `host` names, by its pin, else its address
/// ([`crate::trust::KnownHosts::resolve_index`]); `None` drops it. Every other field stays.
pub fn save_pick(host: &HostTarget, pick: Option<ProfilePick>) -> anyhow::Result<()> {
    crate::trust::KnownHosts::update(|known| {
        if let Some(i) = known.resolve_index(host.asked(), &host.addr, host.port) {
            known.hosts[i].profile = pick;
        }
    })
}

/// What a client does with a picked profile's seat before it dials (§9.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeatGate {
    /// Dial now. The host places the connect, or says why it can't.
    Dial,
    /// `POST /api/v1/profiles/{id}/wake`, then wait: `Getting Kid's desktop ready…`.
    Wake,
    /// The seat is coming up. Poll `enumerate` every [`SEAT_POLL`], show `detail`, offer
    /// **Cancel**; there is no timeout.
    Wait { detail: Option<String> },
    /// The seat can't play now; the line says why. Don't dial.
    Refuse(String),
}

/// What a picker says of a profile somebody else uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Takeover {
    /// The body of "Play on this device instead?". `None` asks nothing: the pick goes on as
    /// it is, without `take_over`.
    pub ask: Option<String>,
    /// The card's line under its state ([`ListedProfile::note`]).
    pub last_used: Option<String>,
}

/// Command line flag beside `--as`: this connect takes the profile over.
pub const TAKE_OVER_ARG: &str = "--take-over";

/// The one rule every desktop shell follows for `p.seat.in_use`.
pub fn takeover(p: &ListedProfile) -> Takeover {
    use pf_l10n::client as m;
    let Some((seat, used)) = (p.seat.as_ref()).and_then(|s| Some((s, s.in_use.as_ref()?))) else {
        return Takeover::default();
    };
    let name = &p.display_name;
    let ask = match used.by.as_deref() {
        _ if used.may_take != Some(true) => None,
        Some("desk") => Some(m::profile_take_desk_body(name)),
        Some("device") => Some(match &seat.occupant {
            Some(device) => m::profile_take_over_body(device, name),
            None => m::profile_take_over_body_unnamed(name),
        }),
        _ => None,
    };
    let last_used = used.last_used_s.map(|s| match s {
        0..60 => m::profile_last_used_just_now().into(),
        60..3600 => m::profile_last_used_minutes(s / 60),
        3600..86400 => m::profile_last_used_hours(s / 3600),
        _ => m::profile_last_used_days(s / 86400),
    });
    Takeover { ask, last_used }
}

/// How often a client re-reads the list while a seat comes up.
pub const SEAT_POLL: Duration = Duration::from_secs(2);

/// The gate for `p`'s seat, as `enumerate` lists it. A stopped seat that needs an unlock
/// dials: the unlock starts it, and the host refuses a wake for it.
pub fn seat_gate(p: &ListedProfile) -> SeatGate {
    let Some(seat) = &p.seat else {
        return SeatGate::Dial;
    };
    match seat.state {
        SeatState::Ready | SeatState::Occupied | SeatState::Other => SeatGate::Dial,
        SeatState::Stopped if p.unlock != UnlockNeed::None => SeatGate::Dial,
        SeatState::Stopped => SeatGate::Wake,
        SeatState::Starting => SeatGate::Wait {
            detail: seat.detail.clone(),
        },
        SeatState::Unavailable => SeatGate::Refuse(
            seat.detail
                .clone()
                .unwrap_or_else(|| pf_l10n::host::reject_seat_unavailable().into()),
        ),
    }
}

/// The line while a seat comes up: `Getting Kid's desktop ready…`.
pub fn waking_line(display_name: &str) -> String {
    pf_l10n::client::profile_waking(display_name)
}

/// The line a failed [`wake`] ends a seat wait with: the host's refusal of another profile's
/// seat (403) as its own sentence, any other failure under the desk it was for.
pub fn wake_failed(display_name: &str, e: &crate::library::LibraryError) -> String {
    match e {
        crate::library::LibraryError::Http(403) => {
            pf_l10n::host::apierr_device_not_allowed_to_wake_seat().into()
        }
        e => pf_l10n::client::profile_wake_failed(display_name, e),
    }
}

/// `GET /api/v1/profiles/enumerate` on the caller's agent, each row as the host sent it.
/// `Ok(None)` when the box has no profiles (404).
#[cfg(fetch)]
pub fn enumerate(
    api: &crate::library::HostApi,
    https: &ureq::Agent,
) -> Result<Option<Vec<ListedProfile>>, crate::library::LibraryError> {
    match api.get_json(https, "/api/v1/profiles/enumerate") {
        Err(crate::library::LibraryError::Http(404)) => Ok(None),
        answer => answer.map(Some),
    }
}

/// [`enumerate`], each row [`worded`](ListedProfile::worded).
#[cfg(fetch)]
pub fn fetch_enumerate(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
) -> Result<Option<Vec<ListedProfile>>, crate::library::LibraryError> {
    let api = crate::library::HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let listed = enumerate(&api, &api.agent()?)?;
    Ok(listed.map(|rows| rows.into_iter().map(ListedProfile::worded).collect()))
}

/// The picture at `path`, a row's [`ListedProfile::avatar`]: [`crate::art_cache`], else the
/// host, which fills the cache. `None` leaves the initials up. Blocks.
#[cfg(desktop)]
pub fn fetch_avatar(api: &crate::library::HostApi, path: &str) -> Option<Vec<u8>> {
    // Anything but a path could name another origin, and this request carries the device's cert.
    if !path.starts_with('/') {
        return None;
    }
    let https = api.agent().ok()?;
    let url = format!("{}{path}", api.base());
    crate::library::resolve_art(api, &https, path, &[url], || false)
}

/// `POST /api/v1/profiles/{id}/wake` on the caller's agent: starts a stopped seat. Any 2xx
/// means it is starting.
#[cfg(fetch)]
pub fn start_seat(
    api: &crate::library::HostApi,
    https: &ureq::Agent,
    id: &str,
) -> Result<crate::library::Reply, crate::library::LibraryError> {
    api.call(https, "POST", &format!("/api/v1/profiles/{id}/wake"), None)
}

/// [`start_seat`], answered with the profile's row, which says `starting` until the seat is up.
/// A refusal is `Http(403)` ([`wake_answer`]).
#[cfg(fetch)]
pub fn wake(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    id: &str,
) -> Result<ListedProfile, crate::library::LibraryError> {
    use crate::library::{HostApi, LibraryError};
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let reply = start_seat(&api, &api.agent()?, id)?;
    serde_json::from_slice::<ListedProfile>(&wake_answer(reply)?)
        .map(ListedProfile::worded)
        .map_err(|e| LibraryError::BadReply(format!("bad JSON: {e}")))
}

/// What `unlock-challenge` answers: 32 fresh bytes, good once and only for the host's
/// `pf_seats::unlock::CHALLENGE_LIFE`, and what the signed message names. `device` is the
/// fingerprint the host knows this device by; a host before 1.0.0 leaves it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnlockChallenge {
    pub challenge: [u8; 32],
    pub names: ChallengeNames,
    pub device: Option<[u8; 32]>,
}

/// What a key proof's message names besides the challenge and the two certificates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChallengeNames {
    /// A person's own account: the `SeatId`'s 32 lowercase hex characters.
    Seat(String),
    /// A locked profile: its id.
    Profile(String),
}

impl UnlockChallenge {
    /// The host's answer, `{ "challenge": "<64 hex>", "seat": "<32 hex>" }` or
    /// `{ "challenge": "<64 hex>", "profile": "<id>" }`, either with `"device": "<64 hex>"`.
    /// `None` for any other shape.
    pub fn parse(body: &[u8]) -> Option<UnlockChallenge> {
        #[derive(Deserialize)]
        struct Wire {
            challenge: String,
            seat: Option<String>,
            profile: Option<String>,
            device: Option<String>,
        }
        let w: Wire = serde_json::from_slice(body).ok()?;
        let lower_hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let names = match (w.seat, w.profile) {
            (Some(seat), None) if seat.len() == 32 && lower_hex(&seat) => {
                ChallengeNames::Seat(seat)
            }
            (None, Some(id)) if crate::unlock::is_profile_id(&id) => ChallengeNames::Profile(id),
            _ => return None,
        };
        let hash = |s: &str| lower_hex(s).then(|| crate::trust::parse_hex32(s))?;
        Some(UnlockChallenge {
            challenge: hash(&w.challenge)?,
            names,
            device: match &w.device {
                Some(device) => Some(hash(device)?),
                None => None,
            },
        })
    }
}

/// `POST /api/v1/profiles/{id}/unlock-challenge` on the device lane: a challenge for this
/// device's unlock key. `api` must carry the box's pin, since the proof names it.
#[cfg(fetch)]
pub fn unlock_challenge(
    api: &crate::library::HostApi,
    id: &str,
) -> Result<UnlockChallenge, crate::library::LibraryError> {
    use crate::library::LibraryError;
    if api.pin.is_none() || !crate::unlock::is_profile_id(id) {
        return Err(LibraryError::Unreachable(
            "no pinned profile to unlock".into(),
        ));
    }
    let https = api.agent()?;
    let path = format!("/api/v1/profiles/{id}/unlock-challenge");
    let body = api.call(&https, "POST", &path, None)?.ok()?;
    UnlockChallenge::parse(&body).ok_or_else(|| LibraryError::BadReply("bad challenge".into()))
}

/// [`Reply::ok`](crate::library::Reply::ok) for a wake. The cert lane answers an unpaired
/// device 401, so a 403 is the host refusing this device the profile's seat, not "pair first".
#[cfg(fetch)]
fn wake_answer(reply: crate::library::Reply) -> Result<Vec<u8>, crate::library::LibraryError> {
    match reply.status {
        403 => Err(crate::library::LibraryError::Http(403)),
        _ => reply.ok(),
    }
}

/// [`fetch_enumerate`] cut off at `budget`; blocks the calling thread. `None`: the read failed
/// or came late. A late read finishes on its own thread into nothing.
#[cfg(fetch)]
pub fn fetch_within(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    budget: Duration,
) -> Option<Option<Vec<ListedProfile>>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (addr, identity) = (addr.to_string(), identity.clone());
    std::thread::Builder::new()
        .name("pf-profiles-fetch".into())
        .spawn(move || {
            let _ = tx.send(fetch_enumerate(
                &addr,
                mgmt_port,
                stream_port,
                &identity,
                pin,
            ));
        })
        .ok()?;
    match rx.recv_timeout(budget) {
        Ok(Ok(listed)) => Some(listed),
        Ok(Err(e)) => {
            tracing::info!(error = %e, "profile list unavailable");
            None
        }
        Err(_) => {
            tracing::info!("profile list late");
            None
        }
    }
}

/// Follows `row`'s seat on the calling thread: [`wake`]s a stopped seat first, then hands
/// `each` that row and every row `enumerate` lists for it, one per [`SEAT_POLL`]. Ends when
/// `each` returns `false`, when `stop` is set after a sleep, or after an `Err`: the line that
/// ends the wait (the wake failed, or the host no longer lists the profile). A failed read
/// waits for the next.
#[cfg(fetch)]
#[allow(clippy::too_many_arguments)]
pub fn watch_seat(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    row: &ListedProfile,
    stop: &std::sync::atomic::AtomicBool,
    mut each: impl FnMut(Result<ListedProfile, String>) -> bool,
) {
    let name = &row.display_name;
    let mut row = row.clone();
    if seat_gate(&row) == SeatGate::Wake {
        match wake(addr, mgmt_port, stream_port, identity, pin, &row.id) {
            Ok(woken) => row = woken,
            Err(e) => {
                each(Err(wake_failed(name, &e)));
                return;
            }
        }
    }
    if !each(Ok(row.clone())) {
        return;
    }
    loop {
        std::thread::sleep(SEAT_POLL);
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let listed = match fetch_enumerate(addr, mgmt_port, stream_port, identity, pin) {
            Ok(listed) => listed,
            Err(e) => {
                tracing::debug!(error = %e, "seat poll");
                continue;
            }
        };
        let Some(polled) = listed.into_iter().flatten().find(|p| p.id == row.id) else {
            each(Err(pf_l10n::client::profile_gone(name)));
            return;
        };
        if !each(Ok(polled)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(fetch)]
    use std::sync::atomic::AtomicBool;

    /// A host another side plays on: the list × the profiles in use → whether a new side asks
    /// who plays (a second seat) or joins the side that plays there.
    #[test]
    fn a_second_seat_is_a_free_profile_apart_from_the_sides_in_play() {
        let row = |id: &str, seat: bool| ListedProfile {
            id: id.into(),
            seat: seat.then(Seat::default),
            ..ListedProfile::default()
        };
        let desk = [row("anna", false), row("ben", false)];
        let seats = [row("anna", true), row("ben", true)];
        let one_seat = [row("anna", true)];
        let mixed = [row("anna", false), row("ben", true)];
        let on_box = |id: &str, kind, take_turns| ListedProfile {
            seat: Some(Seat {
                kind,
                take_turns,
                ..Seat::default()
            }),
            ..row(id, false)
        };
        let shared = |id| on_box(id, SeatKind::Shared, false);
        let door = [shared("anna"), shared("ben"), row("kid", true)];
        let turns = [row("anna", false), on_box("kid", SeatKind::Desktop, true)];
        type Row<'a> = (Option<&'a [ListedProfile]>, &'a [Option<&'a str>], bool);
        let rows: &[Row] = &[
            // No list, or an empty one: one place, and it is taken.
            (None, &[Some("anna")], false),
            (Some(&[]), &[None], false),
            // Profiles on the box's own session share it.
            (Some(&desk), &[Some("anna")], false),
            (Some(&desk), &[None], false),
            // A door: each profile its own seat.
            (Some(&seats), &[Some("anna")], true),
            (Some(&seats), &[Some("anna"), Some("ben")], false),
            (Some(&seats), &[None], true),
            (Some(&one_seat), &[Some("anna")], false),
            // A seat beside the box's session, either way round.
            (Some(&mixed), &[Some("anna")], true),
            (Some(&mixed), &[Some("ben")], true),
            (Some(&mixed), &[None], true),
            (Some(&mixed), &[None, Some("ben")], false),
            // A door lists a seat for a profile that shares the owner's desktop too.
            (Some(&door), &[Some("anna")], true),
            (Some(&door), &[Some("anna"), Some("kid")], false),
            (Some(&door), &[Some("kid")], true),
            (Some(&door[..2]), &[Some("anna")], false),
            // Take-turns profiles play on the box's one console.
            (Some(&turns), &[Some("kid")], false),
            (Some(&turns), &[Some("anna")], false),
        ];
        for &(listed, in_use, want) in rows {
            let ids: Vec<_> = listed.unwrap_or_default().iter().map(|p| &p.id).collect();
            let got = second_seat(listed, in_use);
            assert_eq!(got, want, "{ids:?} with {in_use:?} in use");
        }
    }

    #[test]
    fn a_pick_carries_the_picture_and_a_kept_pick_follows_a_new_one() {
        let row = |avatar: &str| ListedProfile {
            id: "kid".into(),
            display_name: "Kid".into(),
            avatar: Some(avatar.into()),
            ..ListedProfile::default()
        };
        let old = ProfilePick {
            remember: true,
            ..row("/p/kid/avatar?v=old").pick()
        };
        let listed = [row("/p/kid/avatar?v=new"), ListedProfile::default()];
        let kept = picker_decision(Some(&listed), Some(&old), None).remember;
        assert_eq!(
            kept,
            Some(ProfilePick {
                avatar: Some("/p/kid/avatar?v=new".into()),
                ..old.clone()
            })
        );
    }

    #[test]
    fn a_saved_pick_without_a_picture_keeps_its_old_shape() {
        let saved = ProfilePick {
            id: "kid".into(),
            display_name: "Kid".into(),
            ..ProfilePick::default()
        };
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"id": "kid", "display_name": "Kid"})
        );
        assert_eq!(serde_json::from_value::<ProfilePick>(json).unwrap(), saved);
    }

    #[cfg(desktop)]
    #[test]
    fn a_picture_must_be_a_path_on_the_host() {
        let identity = (String::new(), String::new());
        let api = crate::library::HostApi::new("10.0.0.2", 47990, 0, &identity, None);
        assert_eq!(fetch_avatar(&api, "https://elsewhere.example/x.png"), None);
        assert_eq!(fetch_avatar(&api, "@elsewhere.example/x.png"), None);
    }

    #[test]
    fn a_seat_is_dialed_woken_waited_for_or_refused() {
        let with = |state: &str, detail: Option<&str>| -> ListedProfile {
            serde_json::from_value(serde_json::json!({
                "id": "kid", "display_name": "Kid",
                "seat": { "state": state, "detail": detail, "port": 9778 },
            }))
            .unwrap()
        };
        let none: ListedProfile = serde_json::from_value(serde_json::json!({"id": "own"})).unwrap();
        assert_eq!(seat_gate(&none), SeatGate::Dial);
        assert_eq!(seat_gate(&with("ready", None)), SeatGate::Dial);
        assert_eq!(seat_gate(&with("occupied", None)), SeatGate::Dial);
        assert_eq!(seat_gate(&with("stopped", None)), SeatGate::Wake);
        assert_eq!(
            seat_gate(&with("starting", Some("Signing in"))),
            SeatGate::Wait {
                detail: Some("Signing in".into())
            }
        );
        assert_eq!(
            seat_gate(&with("unavailable", Some("Seats are off."))),
            SeatGate::Refuse("Seats are off.".into())
        );
        assert_eq!(waking_line("Kid"), "Getting Kid's desktop ready…");
    }

    /// A wake the host refuses (403) reads as its sentence; an unpaired device (401) and any
    /// other failure keep the desktop's frame.
    #[test]
    fn a_refused_wake_reads_as_the_hosts_sentence() {
        use crate::library::LibraryError;
        assert_eq!(
            wake_failed("Kid", &LibraryError::Http(403)),
            "This device isn't allowed to start another profile's desktop."
        );
        assert_eq!(
            wake_failed("Kid", &LibraryError::Http(500)),
            "Couldn't get Kid's desktop ready \u{2014} the host refused the request (500)"
        );
        #[cfg(fetch)]
        {
            let answer = |status| {
                wake_answer(crate::library::Reply {
                    status,
                    body: Vec::new(),
                })
            };
            let refused = answer(403);
            assert!(
                matches!(refused, Err(LibraryError::Http(403))),
                "{refused:?}"
            );
            let unpaired = answer(401);
            assert!(
                matches!(unpaired, Err(LibraryError::NotPaired)),
                "{unpaired:?}"
            );
        }
    }

    #[derive(Deserialize)]
    struct Vectors {
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        name: String,
        listed: Option<Vec<ListedProfile>>,
        remembered: Option<ProfilePick>,
        link: Option<String>,
        expect: Expect,
    }

    #[derive(Deserialize)]
    struct Expect {
        picker: bool,
        send: Option<String>,
        gone: Option<String>,
        remember: Option<String>,
    }

    #[test]
    fn profiles_follow_the_shared_picker_vectors() {
        let raw = include_str!("../../../../clients/shared/profile-picker-vectors.json");
        let v: Vectors = serde_json::from_str(raw).expect("vectors parse");
        assert!(!v.cases.is_empty());
        for c in v.cases {
            let d = picker_decision(
                c.listed.as_deref(),
                c.remembered.as_ref(),
                c.link.as_deref(),
            );
            assert_eq!(d.picker, c.expect.picker, "{}: picker", c.name);
            assert_eq!(d.send, c.expect.send, "{}: send", c.name);
            assert_eq!(d.gone, c.expect.gone, "{}: gone", c.name);
            assert_eq!(
                d.remember.map(|p| p.id),
                c.expect.remember,
                "{}: remember",
                c.name
            );
        }
    }

    /// A kept pick keeps `remember`, so a shell that saves `remember` back never clears it.
    #[test]
    fn a_kept_pick_keeps_its_remember() {
        let listed: Vec<ListedProfile> = serde_json::from_value(serde_json::json!([
            {"id": "own", "display_name": "Ben"},
            {"id": "kid", "display_name": "Kid"},
        ]))
        .unwrap();
        let saved = ProfilePick {
            id: "kid".into(),
            display_name: "Old name".into(),
            remember: true,
            ..ProfilePick::default()
        };
        let d = picker_decision(Some(&listed), Some(&saved), None);
        let kept = d.remember.expect("still listed");
        assert!(kept.remember);
        assert_eq!(kept.display_name, "Kid");
        let old = ProfilePick {
            remember: false,
            ..saved
        };
        let d = picker_decision(Some(&listed), Some(&old), None);
        assert_eq!(d.remember.map(|p| p.remember), Some(false));
        let json = serde_json::to_string(&old).unwrap();
        assert!(!json.contains("remember"), "{json}");
    }

    #[test]
    fn profiles_decode_a_host_row_and_word_its_seat() {
        let raw = r##"[{"id":"9a3f1c2b7e40","display_name":"Kid","accent":"#f97316",
            "owner":false,"home":"bigpicture","last_used_unix":0,"future":1,
            "seat":{"state":"occupied","port":9777,"occupant":"Ben's Apple TV"}},
            {"id":"x","display_name":"Odd","seat":{"state":"sleeping","port":1}}]"##;
        let rows: Vec<ListedProfile> = serde_json::from_str(raw).unwrap();
        assert_eq!(rows[0].note().as_deref(), Some("In use by Ben's Apple TV"));
        assert_eq!(rows[1].seat.as_ref().unwrap().state, SeatState::Other);
        assert_eq!(initials("anna lena x"), "AL");
    }

    /// A seat line the host names is worded by its id; the supervisor's own text, and an id
    /// from a newer host, stay the host's English.
    #[test]
    fn a_seat_line_is_worded_by_its_id() {
        let seat = |id: Option<&str>| -> ListedProfile {
            serde_json::from_value::<ListedProfile>(serde_json::json!({
                "id": "kid", "display_name": "Kid",
                "seat": {
                    "state": "starting", "detail": "The host's English.", "detail_id": id,
                    "detail_params": { "attempt": "2", "total": "3" },
                },
            }))
            .unwrap()
            .worded()
        };
        let line = |p: &ListedProfile| p.note().unwrap();
        let known = seat(Some("seatline_stage_sign_in_try"));
        assert_eq!(
            line(&known),
            "Signing in to the seat's Windows account (try 2 of 3)…"
        );
        pf_l10n::with_language("en-XA", || {
            let again: ListedProfile = known.clone().worded();
            assert!(line(&again).starts_with('['), "{}", line(&again));
        });
        assert_eq!(
            line(&seat(Some("seatline_from_a_newer_host"))),
            "The host's English."
        );
        assert_eq!(line(&seat(None)), "The host's English.");
        assert_eq!(
            seat_gate(&known),
            SeatGate::Wait {
                detail: Some("Signing in to the seat's Windows account (try 2 of 3)…".into())
            }
        );
    }

    #[cfg(fetch)]
    #[test]
    fn a_seat_watch_hands_on_the_first_row_or_the_wake_failure() {
        let row = |state: &str| -> ListedProfile {
            serde_json::from_value(serde_json::json!({
                "id": "kid", "display_name": "Kid", "seat": { "state": state },
            }))
            .unwrap()
        };
        // An empty identity fails every request before it leaves this machine.
        let (bad, stop) = ((String::new(), String::new()), AtomicBool::new(false));
        let mut seen = Vec::new();
        watch_seat("127.0.0.1", 1, 0, &bad, None, &row("stopped"), &stop, |r| {
            seen.push(r);
            true
        });
        assert!(
            matches!(&seen[..], [Err(l)] if l.starts_with("Couldn't get Kid's desktop ready \u{2014} "))
        );
        seen.clear();
        watch_seat(
            "127.0.0.1",
            1,
            0,
            &bad,
            None,
            &row("starting"),
            &stop,
            |r| {
                seen.push(r);
                false
            },
        );
        assert_eq!(seen, vec![Ok(row("starting"))]);
    }

    /// The contract's five example profiles, then what a newer or older host may send.
    #[test]
    fn a_profile_in_use_asks_and_says_when() {
        let rows: Vec<ListedProfile> = serde_json::from_str(
            r#"[
 {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,"occupant":"iPad",
   "in_use":{"by":"device","last_used_s":720,"may_take":true}}},
 {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,
   "in_use":{"by":"device","last_used_s":null,"may_take":true}}},
 {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,"occupant":"iPad",
   "in_use":{"by":"device","last_used_s":30,"may_take":false}}},
 {"id":"ben","display_name":"Ben","unlock":"key","seat":{"state":"ready","port":9779,
   "in_use":{"by":"desk","last_used_s":null,"may_take":true}}},
 {"id":"ben","display_name":"Ben","unlock":"key","seat":{"state":"ready","port":9779,
   "in_use":{"by":"desk","last_used_s":null,"may_take":false}}}
]"#,
        )
        .unwrap();
        let device = "iPad is playing as Kid. The game keeps running and moves to this device.";
        let unnamed =
            "Another device is playing as Kid. The game keeps running and moves to this device.";
        let desk = "Ben's desktop is open at the host. Its monitors turn off while you play.";
        let want = [
            (Some(device), "In use by iPad", Some("Last used 12 min ago")),
            (Some(unnamed), "In use", None),
            (None, "In use by iPad", Some("Last used just now")),
            (Some(desk), "Open at the host", None),
            (None, "Open at the host", None),
        ];
        assert_eq!(rows.len(), want.len());
        for (i, (row, (ask, note, used))) in rows.iter().zip(want).enumerate() {
            let got = takeover(row);
            assert_eq!(got.ask.as_deref(), ask, "row {i}");
            assert_eq!(row.note().as_deref(), Some(note), "row {i}");
            assert_eq!(got.last_used.as_deref(), used, "row {i}");
        }

        let row = |in_use: &str| -> ListedProfile {
            let raw = format!(r#"{{"id":"kid","seat":{{"state":"ready"{in_use}}}}}"#);
            serde_json::from_str(&raw).unwrap()
        };
        for quiet in [
            "",
            r#","in_use":null"#,
            r#","in_use":{}"#,
            r#","in_use":{"by":null,"last_used_s":null,"may_take":null}"#,
            r#","in_use":{"by":"robot","may_take":true}"#,
        ] {
            assert_eq!(takeover(&row(quiet)), Takeover::default(), "{quiet}");
            assert_eq!(row(quiet).note(), None, "{quiet}");
        }
        let used = |s: u64| {
            takeover(&row(&format!(r#","in_use":{{"last_used_s":{s}}}"#)))
                .last_used
                .unwrap()
        };
        for (s, line) in [
            (59, "Last used just now"),
            (60, "Last used 1 min ago"),
            (3599, "Last used 59 min ago"),
            (3600, "Last used 1 h ago"),
            (86399, "Last used 23 h ago"),
            (86400, "Last used 1 d ago"),
        ] {
            assert_eq!(used(s), line, "{s}");
        }
    }

    /// Who plays on a host for one connect: the shared picker cases through [`ask`], a list that
    /// came late, failed or empty, and the list read again after a refusal. A row where the two
    /// desktop shells compose apart holds `[GTK, WinUI]`.
    #[test]
    fn who_plays_table() {
        use crate::connect::{Connect, ConnectOutcome, ConnectRequest, ExitRoute, WhoPlays};
        use punktfunk_core::reject::RejectReason;

        let row = |id: &str, name: &str| ListedProfile {
            id: id.into(),
            display_name: name.into(),
            ..ListedProfile::default()
        };
        let (own, kid, guest) = (row("own", "Own"), row("kid", "Kid"), row("guest", "Guest"));
        let listed = |rows: &[&ListedProfile]| Some(Some(rows.iter().copied().cloned().collect()));
        let pin = "ab".repeat(32);
        let host = |saved: Option<&ListedProfile>| KnownHost {
            fp_hex: pin.clone(),
            paired: true,
            profile: saved.map(ListedProfile::pick),
            ..KnownHost::default()
        };
        let dial = |send: Option<&str>| Ask::Dial {
            send: send.map(str::to_string),
            row: None,
        };

        // The shared picker cases, as `ask` meets them in a list.
        let raw = include_str!("../../../../clients/shared/profile-picker-vectors.json");
        let v: Vectors = serde_json::from_str(raw).expect("vectors parse");
        for c in v.cases {
            let record = KnownHost {
                profile: c.remembered.clone(),
                ..host(None)
            };
            let rows = c.listed.clone().unwrap_or_default();
            let want = match c.expect.picker {
                true => Ask::Pick {
                    listed: rows,
                    gone: c.expect.gone,
                },
                false => Ask::Dial {
                    row: rows
                        .into_iter()
                        .find(|p| Some(&p.id) == c.expect.send.as_ref()),
                    send: c.expect.send,
                },
            };
            let (got, remember) = ask(Some(&record), c.link.as_deref(), || Some(c.listed));
            assert_eq!(got, want, "{}", c.name);
            assert_eq!(remember.map(|p| p.id), c.expect.remember, "{}", c.name);
        }

        // A list that came late or failed is one answer, `None`: it dials with the link's
        // `as=`, else the saved pick. An empty list has nothing to pick, so it dials as a host
        // without profiles does: with the link's `as=` alone, the saved pick kept.
        let late = || None;
        for (case, fetched, saved, link, want, kept) in [
            (
                "late, a saved pick",
                late(),
                Some(&kid),
                None,
                dial(Some("kid")),
                true,
            ),
            (
                "late, a link",
                late(),
                Some(&kid),
                Some("own"),
                dial(Some("own")),
                true,
            ),
            ("late, nothing saved", late(), None, None, dial(None), true),
            (
                "an empty list",
                listed(&[]),
                Some(&kid),
                None,
                dial(None),
                true,
            ),
            (
                "an empty list, a link",
                listed(&[]),
                Some(&kid),
                Some("own"),
                dial(Some("own")),
                true,
            ),
        ] {
            let record = host(saved);
            let (got, remember) = ask(Some(&record), link, || fetched);
            assert_eq!(got, want, "{case}");
            assert_eq!(
                remember == record.profile,
                kept,
                "{case}: the saved pick stays"
            );
        }
        #[cfg(fetch)]
        {
            let bad = (String::new(), String::new());
            let failed = fetch_within("127.0.0.1", 1, 0, &bad, None, ASK_BUDGET);
            assert_eq!(failed, None, "a failed list");
        }

        // A late list with a saved pick dials it by its id, so a refusal as unknown reads the
        // list again before the pick goes.
        let saved = host(Some(&kid));
        let Ask::Dial { send, .. } = ask(Some(&saved), None, late).0 else {
            panic!("a late list dials");
        };
        let refused = ConnectOutcome::Refused {
            msg: "no".into(),
            reason: RejectReason::ProfileUnknown,
        };
        let req = ConnectRequest {
            host: HostTarget::from(&saved),
            ..ConnectRequest::default()
        };
        let mut c = Connect::start(req, false, true);
        let who = WhoPlays {
            profile: Some(send),
            ..WhoPlays::default()
        };
        c.dial(&pin, false, who);
        let again = ExitRoute::RedialProfile {
            id: "kid".into(),
            msg: "no".into(),
        };
        assert_eq!(
            c.on_exit(&refused, None),
            again,
            "a refusal after a late list"
        );

        // A saved pick the host no longer lists opens the picker, and the decision drops it:
        // both shells save that before the picker shows.
        let (got, remember) = ask(Some(&saved), None, || listed(&[&own, &guest]));
        assert!(matches!(got, Ask::Pick { .. }) && remember.is_none());

        // A host this device isn't paired with refuses the list, and a host with no record has
        // none to give: neither is asked, and the link's `as=` alone dials.
        let unpaired = KnownHost {
            paired: false,
            ..host(Some(&kid))
        };
        for (case, record) in [("unpaired", Some(&unpaired)), ("no record", None)] {
            let asked = std::cell::Cell::new(false);
            let (got, _) = ask(record, Some("own"), || {
                asked.set(true);
                None
            });
            assert_eq!((got, asked.get()), (dial(Some("own")), false), "{case}");
            let (got, _) = ask(record, None, || None);
            assert_eq!(got, dial(None), "{case}, no link");
        }

        // A host with an invite is not asked either, and still plays as the saved pick.
        let link = "punktfunk://invite/0123456789abcdefghjkmnpqrstvwxyz?server=a.example&pq=";
        let link = format!("{link}{}", "d".repeat(64));
        let link = crate::deeplink::parse(&link).unwrap();
        let joined = KnownHost {
            invite: link.invite.map(Box::new),
            ..host(Some(&kid))
        };
        assert!(joined.invite.is_some() && !asks(Some(&joined)));
        let (got, _) = ask(Some(&joined), None, || panic!("not asked"));
        assert_eq!(got, dial(Some("kid")));

        // The list read again after the host refused `kid` as unknown.
        for (case, fetched, want) in [
            (
                "still listed",
                listed(&[&own, &kid]),
                Relisted::Listed(Box::new(kid.clone())),
            ),
            ("no longer listed", listed(&[&own]), Relisted::Gone),
            ("no profiles now", Some(None), Relisted::Gone),
            ("late", late(), Relisted::Unknown),
        ] {
            assert_eq!(relist("kid", || fetched), want, "{case}");
        }
    }
}

//! A profile on a person's own Linux account opens only on the root supervisor's word: the door
//! relays the device's proof and decides nothing (multi-seat contract, `own-account.md`, "Who
//! opens a person's seat"). The proof is the one `ProfileUnlock` the hello announced, else none;
//! the device is the certificate the QUIC handshake authenticated. The client hears `Pending`
//! while the supervisor checks the password and starts the session, and the supervisor hears
//! `Left` once the device is off the seat.
//!
//! No log line, trace field or error carries anything of an unlock but its proof kind and the
//! supervisor's answer code. A browser opens such a profile only on a direct connection, because
//! the page server that relays one reads what it carries: [`refuse_relayed_hello`] ends a relayed
//! dial before the page sends the password.

use super::{link, refuse, Refusal, Said};
use crate::seats::hosts::Seats;
use anyhow::{anyhow, Context, Result};
use pf_seats::ipc::{
    ApiError, Command, CommandResult, Device, ErrorCode, KeyAlg, Proof, UnlockKey,
};
use pf_seats::{Seat, SeatId, Secret};
use punktfunk_core::quic::v2::hello::ClientHello;
use punktfunk_core::quic::v2::msg::{self as v2msg, ProfileUnlock};
use punktfunk_core::quic::v2::registry::FEATURE_PROFILE_UNLOCK;
use punktfunk_core::reject::RejectReason;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the unlock a hello announced may take to follow it.
const PROOF_WAIT: Duration = Duration::from_secs(5);

/// A refusal's message id and its English.
type Words = (&'static str, &'static str);

pub(super) const RELAYED: Words = (
    "close_unlock_needs_direct",
    "This profile opens only over a direct connection to the host, or in the Punktfunk app.",
);
pub(super) const UPDATE: Words = (
    "close_unlock_update_app",
    "This profile needs its account password, and this version of Punktfunk can't send it. Update Punktfunk on this device.",
);
pub(super) const UNREADABLE: Words = (
    "close_unlock_unreadable",
    "Couldn't read the password this device sent. Try again.",
);
pub(super) const SILENT: Words = (
    "close_unlock_silent",
    "The host couldn't reach the service that opens this profile. Try again in a moment.",
);
const NOT_STARTED: Words = (
    "close_unlock_not_started",
    "This profile's desktop didn't start. Try again in a moment.",
);

fn said((id, text): Words) -> Said {
    Said::new(id, text)
}

/// Supervisor codes whose message is the sentence a person reads at the password prompt.
const PROMPT_CODES: &[&str] = &[
    "credential_wrong",
    "credential_must_change",
    "account_locked",
    "pam_unavailable",
    "unlock_locked_out",
    "proof_invalid",
    "account_at_desk",
];

/// The refusals that a password or a key would answer. Only for these does a client with no
/// prompt need an update.
const PROOF_CODES: &[&str] = &["unlock_required", "credential_wrong", "proof_invalid"];

/// The supervisor a connect asks: the live one, or the fake a test armed for `who`, the device's
/// fingerprint, or the profile it names while the device isn't known.
pub(crate) fn seats_for(who: Option<&str>) -> Arc<dyn Seats> {
    #[cfg(test)]
    if let Some(armed) = who.and_then(fake::armed) {
        return armed;
    }
    let _ = who;
    Arc::new(crate::seats::hosts::LiveSeats)
}

/// The device as the supervisor lists it: `fp`, the certificate the QUIC handshake
/// authenticated, and its pairing record's `label` cleaned to the supervisor's rule, else a
/// name that always passes it.
pub(crate) fn device(fp: &str, label: Option<&str>) -> Device {
    let name = crate::native_pairing::sanitize_device_name(label.unwrap_or(""), fp);
    let name = if pf_seats::unlock::valid_device_name(&name) {
        name
    } else {
        format!("device {}", fp.get(..8).unwrap_or("unknown"))
    };
    Device {
        fingerprint: fp.to_owned(),
        name,
    }
}

/// Whether this is a seat host on a person's own Linux account. On Windows the own-account marker
/// names an existing Windows account, which opens with no password from the device.
fn on_own_linux_account() -> bool {
    cfg!(target_os = "linux") && pf_paths::seat::own_account()
}

/// Refuses a relayed browser at a person's own Linux account: the page server that relays it
/// reads the stream and could take over the unlocked session.
async fn refuse_relayed_browser(conn: &link::SessionLink) -> Result<()> {
    if conn.is_web() && conn.via().relay.is_relayed() {
        let refused = refuse(conn, Refusal::UnlockNeedsDirect).await;
        return Err(refused.because("a relayed browser asked for a person's own account"));
    }
    Ok(())
}

/// [`refuse_relayed_browser`] on the host of a person's own Linux account. Any other host lets
/// every browser through.
pub(super) async fn refuse_relayed_browser_here(conn: &link::SessionLink) -> Result<()> {
    if on_own_linux_account() {
        refuse_relayed_browser(conn).await?;
    }
    Ok(())
}

/// Refuses a relayed browser's hello that could bring an account password. The caller runs it
/// before `AuthChallenge`, because the page sends its unlock only behind the answer to that.
///
/// This narrows what an honest page server carries. It doesn't defend against one that answers
/// the page itself, nor against one that leaves out the relay mark.
pub(crate) async fn refuse_relayed_hello(
    conn: &link::SessionLink,
    first: &ClientHello,
    profiles: &crate::profiles::Profiles,
) -> Result<()> {
    if !conn.is_web() || !conn.via().relay.is_relayed() {
        return Ok(());
    }
    let Some(refusal) = relayed_refusal(first, profiles).await else {
        return Ok(());
    };
    let why = "a relayed browser's hello could bring an account password";
    Err(refuse(conn, refusal).await.because(why))
}

/// Why `first`, a relayed browser's hello, is refused before the challenge, `None` when it isn't.
///
/// A profile on a person's own Linux account always is. The hello says only that an unlock
/// follows, and a profile's PIN is announced the same way. So an announced unlock is refused
/// unless this host is sure its profile is on no such account: no profile named, an unknown one
/// and a seat the supervisor doesn't list are refused.
async fn relayed_refusal(
    first: &ClientHello,
    profiles: &crate::profiles::Profiles,
) -> Option<Refusal> {
    if on_own_linux_account() {
        return Some(Refusal::UnlockNeedsDirect);
    }
    let unsure = first.unlock_follows();
    let picked = first
        .profile
        .as_deref()
        .map(|id| profiles.pick(None, Some(id)));
    let Some(Ok(profile)) = picked else {
        return unsure.then_some(Refusal::UnlockNeedsDirect);
    };
    let account = profile.os_account;
    if crate::seats::placement::here(&account) {
        return None;
    }
    // The device isn't known yet, so a test arms its supervisor under the profile's id.
    let seats = seats_for(first.profile.as_deref());
    let snap = tokio::task::spawn_blocking(move || seats.recent_ledger())
        .await
        .unwrap_or_default();
    let row = snap.row_of(&account)?;
    match snap.seat(row) {
        Some((seat, _)) => seat
            .kind
            .starts_on_proof()
            .then_some(Refusal::UnlockNeedsDirect),
        // Windows has no Linux account to protect, whatever its supervisor lists.
        None => (unsure && !cfg!(windows)).then_some(Refusal::UnlockSilent),
    }
}

/// Whether the device `fp` gets a desktop that its person left open and unlocked: where it would
/// end another device's stream on a seat ([`seat_rule`]). `asked` is its hello's `take_over`,
/// which only a device under *Gets its own screen* needs.
///
/// [`seat_rule`]: crate::vdisplay::policy::DisplayPolicyStore::seat_rule
pub(crate) fn takes_over(asked: bool, fp: Option<&str>) -> bool {
    use crate::vdisplay::policy::{prefs, ModeConflict};
    prefs().seat_rule(fp, asked) == ModeConflict::Steal
}

/// The supervisor's yes for `device` onto `row`, a person's own Linux account, with the proof
/// `first` announced: the row as it runs, the device's claim on it, and whether the unlock
/// started a stopped seat. Any other answer closes the connect, typed, and errs. A relayed browser
/// is refused with nothing read: one that names no profile gets this far.
pub(super) async fn unlock(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    recv: &mut link::CtlReader,
    first: &ClientHello,
    row: &Seat,
    device: Option<Device>,
    seats: &Arc<dyn Seats>,
) -> Result<(Seat, Claim, bool)> {
    refuse_relayed_browser(conn).await?;
    let Some(device) = device else {
        let refused = refuse(conn, Refusal::IdentityRequired).await;
        return Err(refused.because("an anonymous client asked for a person's own account"));
    };
    let offered = first.features.has(FEATURE_PROFILE_UNLOCK);
    let proof = if first.unlock_follows() {
        let deadline = tokio::time::Instant::now() + PROOF_WAIT;
        match recv
            .read_profile_unlock(deadline)
            .await
            .ok()
            .and_then(proof_of)
        {
            Some(proof) => proof,
            None => {
                let refusal = match offered {
                    true => Refusal::UnlockUnreadable,
                    false => Refusal::UnlockUpdateApp,
                };
                let why = "the profile unlock the hello announced didn't arrive whole";
                return Err(refuse(conn, refusal).await.because(why));
            }
        }
    } else {
        Proof::None
    };
    tracing::info!(seat = %row.id, proof = proof.kind(), "profile unlock relayed to the seat supervisor");
    let task = {
        let (seats, id) = (Arc::clone(seats), row.id.clone());
        let take_over = takes_over(first.take_over, Some(&device.fingerprint));
        tokio::task::spawn_blocking(move || {
            let claim = Claim::take(&id, &device.fingerprint);
            let unlock = Command::Unlock {
                id,
                device,
                proof,
                take_over,
            };
            (claim, seats.ask(unlock))
        })
    };
    let (claim, answer) = answered(conn, send, task, seats).await?;
    let error = match answer {
        Ok(CommandResult::Unlocked { seat, started }) => {
            tracing::info!(seat = %seat.id, outcome = "unlocked", started, "profile unlock answered");
            return Ok((seat, claim, started));
        }
        Ok(_) => ApiError::new(ErrorCode::Transport, "unlock answered something else"),
        Err(error) => error,
    };
    let code = code_of(&error);
    tracing::info!(seat = %row.id, outcome = %code, "profile unlock answered");
    let refused = refuse(conn, Refusal::UnlockAnswer(error, offered)).await;
    Err(refused.because(format!("profile unlock refused: {code}")))
}

type Unlocking = tokio::task::JoinHandle<(Claim, Result<CommandResult, ApiError>)>;

/// `task`'s answer, with `Pending` to the client every [`super::PENDING_EVERY`] meanwhile. A
/// client that goes first leaves an unlock it never hears to [`watch_left`].
async fn answered(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    mut task: Unlocking,
    seats: &Arc<dyn Seats>,
) -> Result<(Claim, Result<CommandResult, ApiError>)> {
    let mut pending = tokio::time::interval(super::PENDING_EVERY);
    let gone = loop {
        tokio::select! {
            joined = &mut task => return joined.context("profile unlock task"),
            _ = conn.closed() => break "client left while its profile unlocked",
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(super::PENDING_EVERY, sent).await, Ok(Ok(_))) {
                    break "client stopped reading while its profile unlocked";
                }
            }
        }
    };
    let seats = Arc::clone(seats);
    tokio::spawn(async move {
        if let Ok((claim, Ok(CommandResult::Unlocked { .. }))) = task.await {
            watch_left(seats, claim, false);
        }
    });
    Err(anyhow!(gone))
}

/// `unlock` as the supervisor takes it: the password into a [`Secret`], keys and signatures as
/// lowercase hex. The wire's copy wipes as `unlock` drops. `None` for a kind or algorithm the
/// decoder already refuses.
fn proof_of(unlock: ProfileUnlock) -> Option<Proof> {
    match unlock.kind {
        v2msg::UNLOCK_PASSWORD => {
            let alg = match unlock.enroll_alg {
                v2msg::ENROLL_NONE => None,
                v2msg::ENROLL_P256 => Some(KeyAlg::P256),
                v2msg::ENROLL_RSA2048 => Some(KeyAlg::Rsa2048),
                _ => return None,
            };
            let password = std::str::from_utf8(&unlock.secret[..]).ok()?;
            Some(Proof::Password {
                password: Secret::new(password.to_owned()),
                stay_signed_in: unlock.stay_signed_in,
                enroll: alg.map(|alg| UnlockKey {
                    alg,
                    public: hex::encode(&unlock.enroll_key),
                }),
            })
        }
        v2msg::UNLOCK_KEY_PROOF => Some(Proof::Key {
            signature: hex::encode(&unlock.secret[..]),
        }),
        _ => None,
    }
}

/// A refusal at the prompt: `ProfileLocked` with `words` for a client that offered the
/// unlock, the update sentence for one that can't send it.
fn locked(offered: bool, words: Said) -> (RejectReason, Said) {
    if offered {
        (RejectReason::ProfileLocked, words)
    } else {
        (RejectReason::SeatUnavailable, said(UPDATE))
    }
}

/// What the client hears when the supervisor didn't let it on. A refusal at the prompt carries
/// the supervisor's sentence and its message `apierr_<code>`, none for `unlock_required` (show
/// the prompt). A client with no prompt hears the update sentence only where a prompt would help
/// ([`PROOF_CODES`]), else the supervisor's sentence. A supervisor that didn't answer, or a seat
/// that didn't start, is `SeatUnavailable` with a plain sentence: the supervisor's other messages
/// are the operator's.
pub(super) fn refusal(error: &ApiError, offered: bool) -> (RejectReason, Said) {
    let backend = |sentence: &str| Said {
        text: sentence.to_string(),
        id: error
            .said
            .as_deref()
            .map_or_else(String::new, |code| format!("apierr_{code}")),
        params: error.params.clone().into_iter().collect(),
    };
    let prompt = match (error.code, error.refusal_code()) {
        (ErrorCode::Backend, Some("unlock_required")) => Some(Said::default()),
        (ErrorCode::Backend, Some(code)) if PROMPT_CODES.contains(&code) => {
            Some(backend(error.sentence()))
        }
        (ErrorCode::Capacity, _) => Some(backend(&error.message)),
        _ => None,
    };
    let proof_helps = error
        .refusal_code()
        .is_some_and(|code| PROOF_CODES.contains(&code));
    match prompt {
        Some(words) if !offered && !proof_helps => (RejectReason::SeatUnavailable, words),
        Some(words) => locked(offered, words),
        None if error.code == ErrorCode::Transport => (RejectReason::SeatUnavailable, said(SILENT)),
        None => (RejectReason::SeatUnavailable, said(NOT_STARTED)),
    }
}

/// The code an answer leads with, for the log: a backend refusal's own, else the error's.
fn code_of(error: &ApiError) -> String {
    error.refusal_code().map(str::to_owned).unwrap_or_else(|| {
        serde_json::to_value(error.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    })
}

/// Each (seat, device) a connect may still hold, and how many such connects. A connect claims
/// before it asks to unlock, and the last claim to go sends `Left` under this lock, so a `Left`
/// never reaches the supervisor after the rejoin that followed it. One lock for every seat: a
/// supervisor that hangs on a `Left` holds the next unlock's claim too.
static CLAIMS: Mutex<BTreeMap<(String, String), u32>> = Mutex::new(BTreeMap::new());

fn claims() -> std::sync::MutexGuard<'static, BTreeMap<(String, String), u32>> {
    CLAIMS.lock().unwrap_or_else(|e| e.into_inner())
}

/// One connect's claim on a person's seat for its device. Dropped, it lets go with no `Left`.
pub(crate) struct Claim {
    seat: SeatId,
    fp: String,
}

impl Claim {
    /// Blocking: waits out a `Left` in flight.
    fn take(seat: &SeatId, fp: &str) -> Claim {
        let claim = Claim {
            seat: seat.clone(),
            fp: fp.to_owned(),
        };
        *claims().entry(claim.key()).or_insert(0) += 1;
        claim
    }

    fn key(&self) -> (String, String) {
        (self.seat.as_str().to_owned(), self.fp.clone())
    }

    /// The device is off the seat: the last claim tells the supervisor. Blocking.
    fn leave(self, seats: &dyn Seats) {
        let held = claims();
        if held.get(&self.key()) == Some(&1) {
            let left = seats.ask(Command::Left {
                id: self.seat.clone(),
                fingerprint: self.fp.clone(),
            });
            if let Err(error) = left {
                tracing::debug!(code = ?error.code, "seat supervisor did not take a device that left");
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut held = claims();
        let key = self.key();
        match held.get_mut(&key) {
            Some(n) if *n > 1 => *n -= 1,
            _ => {
                held.remove(&key);
            }
        }
    }
}

/// Watches the claim's seat, then lets the claim go: with a `Left` once its seat host, answering,
/// misses the device twice in a row after it landed, after [`super::SEAT_LANDING`] when it never
/// did, or at once when no `landing` is due; with none once the seat has said nothing for
/// [`super::SEAT_SILENCE`]. Spawns, so it runs inside the runtime.
pub(super) fn watch_left(seats: Arc<dyn Seats>, claim: Claim, landing: bool) {
    tokio::spawn(async move {
        let started = Instant::now();
        let (mut heard, mut landed, mut missed) = (started, !landing, 0);
        loop {
            tokio::time::sleep(super::SEAT_POLL).await;
            let (asking, id, fp) = (Arc::clone(&seats), claim.seat.clone(), claim.fp.clone());
            let asked = tokio::task::spawn_blocking(move || on_seat(&*asking, &id, &fp));
            let here = tokio::time::timeout(super::SEAT_SILENCE, asked)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if let Some(here) = here {
                heard = Instant::now();
                landed |= here;
                missed = if here { 0 } else { missed + 1 };
            }
            match settle(here, landed, missed, started.elapsed(), heard.elapsed()) {
                Some(true) => {
                    let _ = tokio::task::spawn_blocking(move || claim.leave(&*seats)).await;
                    return;
                }
                Some(false) => return,
                None => {}
            }
        }
    });
}

/// One look's verdict: `Some(true)` the device is gone, `Some(false)` stop with no `Left`,
/// `None` look again. `missed` counts the answering looks in a row without the device.
fn settle(
    here: Option<bool>,
    landed: bool,
    missed: u32,
    waited: Duration,
    silent: Duration,
) -> Option<bool> {
    match here {
        Some(false) if missed >= 2 && (landed || waited > super::SEAT_LANDING) => Some(true),
        None if silent > super::SEAT_SILENCE => Some(false),
        _ => None,
    }
}

/// Whether `fp` streams on seat `id`; `None` when the seat isn't running or its host doesn't say.
fn on_seat(seats: &dyn Seats, id: &SeatId, fp: &str) -> Option<bool> {
    let ledger = seats.ledger();
    let (seat, _) = ledger.seat(id.as_str())?;
    if seat.runtime.state != pf_seats::RuntimeState::Running {
        return None;
    }
    let who = crate::seats::occupants(seat)?;
    Some(
        who.iter()
            .any(|o| crate::session_status::is_client(&o.client, fp)),
    )
}

/// A supervisor a test scripts, armed per device fingerprint or profile id so no other test's
/// connect meets it.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::seats::hosts::{Answer, Forwarded, Target};
    use crate::seats::Snapshot;

    type Answers = Box<dyn Fn(&Command) -> Result<CommandResult, ApiError> + Send + Sync>;

    /// The ledger it lists, the answer to every other command, and what it was asked. No seat
    /// host answers a call.
    pub(crate) struct Fake {
        pub(crate) seats: Vec<Seat>,
        pub(crate) answer: Answers,
        /// How long an `Unlock` takes before it answers.
        pub(crate) unlock_takes: Duration,
        pub(crate) asked: Mutex<Vec<Command>>,
        pub(crate) called: Mutex<Vec<Target>>,
    }

    impl Fake {
        pub(crate) fn new(
            seats: Vec<Seat>,
            answer: impl Fn(&Command) -> Result<CommandResult, ApiError> + Send + Sync + 'static,
        ) -> Fake {
            Fake {
                seats,
                answer: Box::new(answer),
                unlock_takes: Duration::ZERO,
                asked: Mutex::new(Vec::new()),
                called: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn asked(&self) -> Vec<Command> {
            self.asked.lock().unwrap().clone()
        }

        pub(crate) fn called(&self) -> Vec<Target> {
            self.called.lock().unwrap().clone()
        }
    }

    impl Seats for Fake {
        fn snapshot(&self) -> Arc<Snapshot> {
            Arc::new(self.ledger())
        }

        fn call(&self, target: &Target, _: Forwarded, _: &crate::seats::Turn) -> Answer {
            self.called.lock().unwrap().push(target.clone());
            Answer::Down
        }

        fn ledger(&self) -> Snapshot {
            Snapshot {
                on: true,
                seats: self.seats.clone(),
                ..Snapshot::default()
            }
        }

        fn ask(&self, command: Command) -> Result<CommandResult, ApiError> {
            if matches!(command, Command::Unlock { .. }) {
                std::thread::sleep(self.unlock_takes);
            }
            let answer = (self.answer)(&command);
            self.asked.lock().unwrap().push(command);
            answer
        }

        fn sent_to(&self, _: &str) -> Vec<crate::seats::sent::Sent> {
            Vec::new()
        }
    }

    /// The ML-DSA-87 fingerprint of [`person`]'s host, which a redirect names.
    pub(crate) const SEAT_PIN: &str =
        "87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed87ed";

    /// A person's own Linux account, running, its host pinned and on `port`.
    pub(crate) fn person(id: &str, port: u16) -> Seat {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "Jane", "account": "jdoe", "display_slot": 12,
            "native_port": port, "mgmt_port": 47995, "runtime": { "state": "running" },
            "fingerprint": "5eed".repeat(16), "pq_fingerprint": SEAT_PIN, "adopted_uid": 1500,
        }))
        .unwrap()
    }

    /// A supervisor refusal as the supervisor words it.
    pub(crate) fn refused(code: &str, sentence: &str) -> ApiError {
        ApiError::from(pf_seats::BackendError::new(code, sentence))
    }

    static ARMED: Mutex<Vec<(String, Arc<dyn Seats>)>> = Mutex::new(Vec::new());

    /// While the guard lives, a connect from the device or for the profile `who` asks `seats`.
    pub(crate) fn arm(who: &str, seats: Arc<dyn Seats>) -> Armed {
        ARMED.lock().unwrap().push((who.to_owned(), seats));
        Armed(who.to_owned())
    }

    pub(crate) struct Armed(String);

    impl Drop for Armed {
        fn drop(&mut self) {
            let mut armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
            armed.retain(|(fp, _)| fp != &self.0);
        }
    }

    pub(super) fn armed(fp: &str) -> Option<Arc<dyn Seats>> {
        let armed = ARMED.lock().unwrap_or_else(|e| e.into_inner());
        armed
            .iter()
            .find(|(armed, _)| armed.eq_ignore_ascii_case(fp))
            .map(|(_, seats)| Arc::clone(seats))
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{refused, Fake};
    use super::*;
    use punktfunk_core::quic::v2::msg::Zeroizing;

    fn unlock(kind: u8, secret: &[u8], stay: bool, alg: u8, key: Vec<u8>) -> ProfileUnlock {
        ProfileUnlock::new(kind, Zeroizing::new(secret.to_vec()), stay, alg, key).unwrap()
    }

    /// The password reaches the supervisor as typed, never trimmed; a key to enrol and a
    /// signature as lowercase hex.
    #[test]
    fn each_proof_kind_maps_to_the_supervisor_s() {
        let p256 = [vec![4u8], vec![0xab; 64]].concat();
        let typed = " hunter2 Bärbel ";
        let Some(Proof::Password {
            password,
            stay_signed_in,
            enroll,
        }) = proof_of(unlock(
            v2msg::UNLOCK_PASSWORD,
            typed.as_bytes(),
            true,
            v2msg::ENROLL_P256,
            p256.clone(),
        ))
        else {
            panic!("a password")
        };
        assert_eq!(password.expose(), typed);
        assert!(stay_signed_in);
        assert_eq!(
            enroll,
            Some(UnlockKey {
                alg: KeyAlg::P256,
                public: hex::encode(&p256)
            })
        );
        let rsa = [vec![0x30u8], vec![0xCD; 269]].concat();
        let Some(Proof::Password { enroll, .. }) = proof_of(unlock(
            v2msg::UNLOCK_PASSWORD,
            b"pw",
            false,
            v2msg::ENROLL_RSA2048,
            rsa.clone(),
        )) else {
            panic!("a password")
        };
        assert_eq!(enroll.unwrap().public, hex::encode(&rsa));
        let bare = proof_of(unlock(v2msg::UNLOCK_PASSWORD, b"pw", false, 0, Vec::new()));
        assert!(matches!(
            bare,
            Some(Proof::Password {
                enroll: None,
                stay_signed_in: false,
                ..
            })
        ));
        let signed = proof_of(unlock(
            v2msg::UNLOCK_KEY_PROOF,
            &[0x30, 0xAB],
            false,
            0,
            Vec::new(),
        ));
        assert_eq!(
            signed,
            Some(Proof::Key {
                signature: "30ab".into()
            })
        );
    }

    /// An open desktop goes to a device under *Takes over*, by its own rule or the box's, asked or
    /// not, and to one under *Gets its own screen* that asked. No other rule gets it, nor any
    /// device while the box allows no takeover, nor one that a friend invite let in.
    #[test]
    fn an_open_desktop_goes_by_the_rule_for_a_seat_in_use() {
        use crate::test_support::in_scratch_child_with;
        use crate::vdisplay::policy::{prefs, ClientOverlay, DisplayPolicy, ModeConflict};
        const TEST: &str = "an_open_desktop_goes_by_the_rule_for_a_seat_in_use";
        let mut in_child = false;
        for takeover in ["1", "0"] {
            let vars = [("PUNKTFUNK_SEAT_TAKEOVER", takeover)];
            in_child = in_scratch_child_with(module_path!(), TEST, &vars);
        }
        if !in_child {
            return;
        }
        let on = pf_host_config::config().seat_takeover;
        // Whether each gets it without the ask, and with it. The last has only the box's rule.
        let rules = [
            ("a1", Some(ModeConflict::Separate), [false, on]),
            ("b2", Some(ModeConflict::Steal), [on, on]),
            ("c3", Some(ModeConflict::Join), [false, false]),
            ("d4", Some(ModeConflict::Reject), [false, false]),
            ("e5", None, [on, on]),
        ];
        let mut policy = DisplayPolicy {
            mode_conflict: ModeConflict::Steal,
            ..DisplayPolicy::default()
        };
        for (fp, rule, _) in rules {
            let mut overlay = ClientOverlay::default();
            overlay.mode_conflict = rule;
            policy.clients.insert(fp.repeat(32), overlay);
        }
        prefs().set(policy).unwrap();
        let takes = |fp: &str| [false, true].map(|asked| takes_over(asked, Some(fp)));
        for (fp, rule, gets) in rules {
            assert_eq!(takes(&fp.repeat(32)), gets, "{rule:?} {on}");
        }

        let np = crate::test_support::scratch().join("paired.json");
        let np = crate::native_pairing::NativePairing::load_with(Some(np), None, false);
        let np = Arc::new(np.unwrap());
        np.tell_who_came_by_invite();
        for (fp, rule, _) in rules {
            let fp = fp.repeat(32);
            np.admit_a_friend(&fp);
            assert_eq!(takes(&fp), [false, false], "{rule:?}, by invite");
        }
    }

    /// A client that offered the unlock reads the supervisor's sentence at its prompt, none for
    /// `unlock_required`. One with no prompt is told to update where a prompt would help, and reads
    /// the same sentence as any other client elsewhere. Nothing else the supervisor says reaches a
    /// client.
    #[test]
    fn each_refusal_reaches_each_client_generation() {
        use RejectReason::{ProfileLocked, SeatUnavailable};
        let wrong = refused("credential_wrong", "That isn't jdoe's password.");
        let cases = [
            (refused("unlock_required", "x"), (ProfileLocked, "")),
            (
                wrong.clone(),
                (ProfileLocked, "That isn't jdoe's password."),
            ),
            (
                refused("credential_must_change", "Expired."),
                (ProfileLocked, "Expired."),
            ),
            (
                refused("account_locked", "Locked."),
                (ProfileLocked, "Locked."),
            ),
            (
                refused("pam_unavailable", "No login."),
                (ProfileLocked, "No login."),
            ),
            (
                refused("unlock_locked_out", "Wait 12 min."),
                (ProfileLocked, "Wait 12 min."),
            ),
            (
                refused("proof_invalid", "Type it."),
                (ProfileLocked, "Type it."),
            ),
            (
                refused("account_at_desk", "At the desk."),
                (ProfileLocked, "At the desk."),
            ),
            (
                ApiError::new(ErrorCode::Capacity, "Sign one out."),
                (ProfileLocked, "Sign one out."),
            ),
            (
                refused("seat_dirs", "create /var/lib/x: denied"),
                (SeatUnavailable, NOT_STARTED.1),
            ),
            (
                ApiError::new(ErrorCode::InvalidRequest, "device name is bad"),
                (SeatUnavailable, NOT_STARTED.1),
            ),
            (
                ApiError::new(ErrorCode::Transport, "connect: No such file"),
                (SeatUnavailable, SILENT.1),
            ),
        ];
        let heard = |error: &ApiError, offered: bool| {
            let (reason, words) = refusal(error, offered);
            (reason, words.text)
        };
        for (error, (reason, sentence)) in &cases {
            let want = (*reason, sentence.to_string());
            assert_eq!(heard(error, true), want, "{}", error.message);
        }
        let answered_by_a_prompt = ["unlock_required", "credential_wrong", "proof_invalid"];
        for (error, (_, sentence)) in &cases {
            let sentence = match error.refusal_code() {
                Some(code) if answered_by_a_prompt.contains(&code) => UPDATE.1,
                _ => sentence,
            };
            let want = (SeatUnavailable, sentence.to_string());
            assert_eq!(heard(error, false), want, "{}", error.message);
        }
        let desk = refused("account_at_desk", "At the desk.").said("account_at_desk");
        assert_eq!(refusal(&desk, false).1.id, "apierr_account_at_desk");
        let worded = refusal(&wrong.clone().said("credential_wrong_windows"), true).1;
        assert_eq!(worded.id, "apierr_credential_wrong_windows");
        assert_eq!(refusal(&wrong, true).1.id, "");
        assert_eq!(refusal(&wrong, false).1.id, UPDATE.0);
        assert_eq!(code_of(&wrong), "credential_wrong");
        assert_eq!(
            code_of(&ApiError::new(ErrorCode::Transport, "read: timed out")),
            "transport"
        );
        // An older supervisor's answer carries the code only in its message.
        assert_eq!(wrong.refusal.as_deref(), Some("credential_wrong"));
        for (error, _) in &cases {
            let older = ApiError {
                refusal: None,
                ..error.clone()
            };
            assert_eq!(code_of(&older), code_of(error), "{}", error.message);
            for offered in [true, false] {
                let want = heard(error, offered);
                assert_eq!(heard(&older, offered), want, "{}", error.message);
            }
        }
    }

    /// The pairing record's name as the supervisor takes it, or one that always passes.
    #[test]
    fn a_device_name_always_passes_the_supervisor_s_rule() {
        let fp = "ab".repeat(32);
        for label in [Some("Jane's iPhone"), Some("\u{202E}x\n"), Some(""), None] {
            let named = device(&fp, label);
            assert!(
                pf_seats::unlock::valid_device_name(&named.name),
                "{label:?}"
            );
            assert_eq!(named.fingerprint, fp);
        }
        assert_eq!(device(&fp, Some("Jane's iPhone")).name, "Jane's iPhone");
        assert_eq!(device(&fp, None).name, "device abababab");
        let long = device(&fp, Some(&"ä".repeat(80))).name;
        assert!(pf_seats::unlock::valid_device_name(&long));
    }

    /// A device counts as gone only on two answering looks in a row without it, once it landed
    /// or the landing is long overdue. A seat that can't say for too long ends the watch with
    /// no `Left`.
    #[test]
    fn a_device_leaves_only_once_its_seat_twice_misses_it() {
        let s = Duration::from_secs;
        let at = |here, landed, missed, waited, silent| {
            settle(here, landed, missed, s(waited), s(silent))
        };
        assert_eq!(at(Some(true), true, 0, 600, 0), None, "playing");
        assert_eq!(
            at(Some(false), true, 1, 600, 0),
            None,
            "one miss: a reconnect"
        );
        assert_eq!(at(Some(false), true, 2, 600, 0), Some(true), "gone");
        assert_eq!(at(Some(false), false, 5, 30, 0), None, "still dialling in");
        assert_eq!(at(Some(false), false, 5, 121, 0), Some(true), "never came");
        assert_eq!(at(None, true, 0, 600, 30), None, "a seat that blinked");
        assert_eq!(at(None, true, 0, 600, 61), Some(false), "a seat that hangs");
    }

    /// A device that is only a controller on the seat reads as gone: the watch asks who streams.
    /// So its claim is let go once its time to show up on the seat is over.
    #[test]
    fn a_controller_alone_is_let_go_once_its_time_to_show_up_is_over() {
        let seat = super::fake::person(&"c7".repeat(16), 9780);
        let fp = "aa".repeat(32);
        let client = fp[..12].to_owned();
        let _host = crate::seats::placement::plane_fake::arm_host(seat.id.as_str(), move |_| {
            Some(serde_json::json!({"sessions": [], "controllers": [{"client": client}]}))
        });
        let sup = Fake::new(vec![seat.clone()], |_| Ok(CommandResult::Left));
        let here = on_seat(&sup, &seat.id, &fp);
        assert_eq!(here, Some(false));
        let show_up = super::super::SEAT_LANDING;
        let at = |waited| settle(here, false, 2, waited, Duration::ZERO);
        assert_eq!(at(show_up), None);
        assert_eq!(at(show_up + Duration::from_secs(1)), Some(true));
    }

    /// Only the last of a device's claims on a seat tells the supervisor it left; another
    /// device's or another seat's claim changes nothing.
    #[test]
    fn only_the_last_claim_sends_left() {
        let sup = Fake::new(Vec::new(), |_| Ok(CommandResult::Left));
        let seat = SeatId::parse("c1a1".repeat(8)).unwrap();
        let other = SeatId::parse("c1a2".repeat(8)).unwrap();
        let (me, them) = ("aa".repeat(32), "bb".repeat(32));
        let first = Claim::take(&seat, &me);
        let second = Claim::take(&seat, &me);
        let elsewhere = Claim::take(&other, &me);
        let theirs = Claim::take(&seat, &them);
        first.leave(&sup);
        assert!(sup.asked().is_empty(), "the second connect may still play");
        drop(theirs);
        drop(elsewhere);
        second.leave(&sup);
        assert_eq!(
            sup.asked(),
            [Command::Left {
                id: seat.clone(),
                fingerprint: me.clone()
            }]
        );
        let again = Claim::take(&seat, &me);
        drop(again);
        assert!(!claims().contains_key(&(seat.as_str().to_owned(), me)));
    }
}

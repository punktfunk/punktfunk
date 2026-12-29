//! The lock screen of the login this host streams, on the host of a person's desk login
//! ([`pf_paths::seat::SeatRole::PersonDesk`]). Every other host does nothing here: a paired
//! device opens the owner's host without the account's password, so the owner's lock stays.
//!
//! The seat supervisor started this host for a device that proved the account's password or
//! unlock key, and only such devices are on its pairing list. The lock screen would ask them for
//! the same proof, so [`open`] lifts it for a stream. It goes back up once the last stream ended,
//! before the monitors come back. A desktop that was found unlocked is left as found.
//!
//! On GNOME the monitors are dark before the lock goes, and stay so until the stream's layout
//! leaves them out ([`crate::vdisplay::keep_dark`]). A stream that ends sooner locks first and
//! powers them on after.
//!
//! [`open`] applies the supervisor's rule again (`pf_seats`, `linux/desk.rs`), because a device
//! may dial this host directly: a locked desktop opens, an unlocked one only for a device that
//! would take over a seat in use ([`takes_over`]), and one behind another user's session never.
//! [`check`] applies it to a session that shows no desktop, whose input would still reach it.
//! Input goes to whoever is in the foreground, so [`stop_when_left`] ends every session once that
//! is another user.
//!
//! While the lock screen is lifted, a file in the unit's runtime folder names the login
//! ([`pf_paths::seat::DESK_LIFTED`]). It is written before the lock goes and removed after the
//! lock is back, so the unit's `ExecStopPost=` also locks behind a host that was killed.

use crate::lifecycle::Lifecycle;
use crate::native::{link::SessionLink, Said};
use pf_seats::linux::{own_desk_login, set_lock, DeskLogin, DeskState};
use punktfunk_core::quic::v2::hello::ClientHello;
use punktfunk_core::reject::RejectReason;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long the desktop gets to act on logind's ask. GNOME refuses a capture until its lock
/// screen is gone.
const ANSWER: Duration = Duration::from_secs(2);

/// Monitors kept dark over an unlock. The last holder's drop powers on those still in the layout.
type Dark = Arc<dyn Send + Sync>;

struct Desk {
    /// The streams that hold the lock screen down. One that is stopping no longer does.
    streams: Vec<Lifecycle>,
    /// The login whose lock screen this host lifted.
    lifted: Option<String>,
    /// What the streams of that unlock hold.
    dark: Option<Weak<dyn Send + Sync>>,
    machine: Machine,
}

/// The login and its lock, which a test stands in for.
struct Machine {
    mark: PathBuf,
    login: fn() -> Option<DeskLogin>,
    set_lock: fn(&str, bool) -> bool,
    keep_dark: fn() -> Option<Dark>,
}

static DESK: Mutex<Option<Desk>> = Mutex::new(None);

/// The account whose login went behind another user's session, once [`watch`] ended this host's
/// sessions for it.
static BEHIND: OnceLock<String> = OnceLock::new();

/// The desk of this process, `None` on a host that streams no person's desk login.
fn desk() -> Option<MutexGuard<'static, Option<Desk>>> {
    if !pf_paths::seat::role().is_person_desk() {
        return None;
    }
    let mut desk = DESK.lock().unwrap_or_else(|e| e.into_inner());
    desk.get_or_insert_with(|| {
        let folder = std::env::var_os("RUNTIME_DIRECTORY").unwrap_or_default();
        Desk {
            streams: Vec::new(),
            lifted: None,
            dark: None,
            machine: Machine {
                mark: PathBuf::from(folder).join(pf_paths::seat::DESK_LIFTED),
                login: own_desk_login,
                set_lock: |session, lock| {
                    let done = set_lock(session, lock);
                    if let Err(error) = &done {
                        tracing::warn!(session, lock, %error, "lock screen not set");
                    }
                    done.is_ok()
                },
                keep_dark: || Some(crate::vdisplay::keep_dark()?),
            },
        }
    });
    Some(desk)
}

impl Desk {
    /// The login a device may reach now, or who is at the desk instead. Changes nothing.
    fn admit(&self, take_over: bool) -> Result<DeskLogin, Option<DeskLogin>> {
        let login = (self.machine.login)().ok_or(None)?;
        let given = match login.state {
            DeskState::Locked => true,
            DeskState::Open => take_over || self.lifted.as_ref() == Some(&login.session),
            DeskState::Background => false,
        };
        if given {
            Ok(login)
        } else {
            Err(Some(login))
        }
    }

    /// Lets `life` stream the login, its lock screen lifted, or hands back who is at the desk.
    /// The monitors go dark before the lock does. The caller drops its [`Dark`] only once the
    /// lock is back.
    fn open(
        &mut self,
        life: &Lifecycle,
        take_over: bool,
    ) -> Result<Option<Dark>, Option<DeskLogin>> {
        let login = self.admit(take_over)?;
        self.streams.push(life.clone());
        if login.state != DeskState::Locked {
            return Ok(self.dark.as_ref().and_then(Weak::upgrade));
        }
        let dark = (self.machine.keep_dark)();
        self.dark = dark.as_ref().map(Arc::downgrade);
        self.lift(&login.session);
        Ok(dark)
    }

    /// Without the mark a killed host would leave the desktop open, so the lock then stays.
    fn lift(&mut self, session: &str) {
        if let Err(error) = std::fs::write(&self.machine.mark, format!("{session}\n")) {
            tracing::warn!(%error, "lock screen left up: its mark was not written");
            return;
        }
        self.lifted = Some(session.to_owned());
        tracing::info!(session, "lock screen lifted for a stream");
        if (self.machine.set_lock)(session, false) {
            self.wait_for(DeskState::Open);
        }
    }

    /// Puts the lock screen back once no stream is left. The mark goes only once the login was seen
    /// locked, or is gone. Until then [`watch`] asks again, and so does the unit as this host
    /// stops. Once it went, an unlocked desktop means that the person is back.
    fn settle(&mut self) {
        self.streams.retain(|life| !life.stopping());
        if !self.streams.is_empty() {
            return;
        }
        let Some(session) = self.lifted.clone() else {
            return;
        };
        let asked = (self.machine.set_lock)(&session, true);
        if asked {
            self.wait_for(DeskState::Locked);
        }
        match (self.machine.login)() {
            Some(now) if now.session == session && now.state == DeskState::Locked => {
                tracing::info!(session, "lock screen back up");
            }
            // The person has another login by now, and logind no longer knows this one.
            Some(now) if now.session != session && !asked => {}
            // `None` also stands for a logind that gave no answer.
            _ => return,
        }
        self.lifted = None;
        if let Err(error) = std::fs::remove_file(&self.machine.mark) {
            tracing::warn!(%error, "lock screen mark not removed");
        }
    }

    /// Waits for the login to reach `state`. One behind another user's session shows nothing, so
    /// nothing waits for it.
    fn wait_for(&self, state: DeskState) {
        let until = Instant::now() + ANSWER;
        let reached = |now: DeskState| now == state || now == DeskState::Background;
        while (self.machine.login)().is_some_and(|login| !reached(login.state)) {
            if Instant::now() >= until {
                tracing::warn!(
                    ?state,
                    "the desktop did not follow its lock screen's change"
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A session's hold on the lifted lock screen: it goes back up also after a session that ended
/// before it streamed, and only then do monitors kept dark come on.
pub(crate) struct Held(Option<Dark>);

impl Drop for Held {
    fn drop(&mut self) {
        settle();
        self.0 = None;
    }
}

/// Lets the session `life` stream the login at the desk, or closes `conn` with who is there. A
/// speed test shows no desktop, so it is only [`check`]ed.
pub(crate) async fn open(
    life: &Lifecycle,
    conn: &SessionLink,
    first: &ClientHello,
) -> anyhow::Result<Option<Held>> {
    if !pf_paths::seat::role().is_person_desk() {
        return Ok(None);
    }
    if first.probe_only {
        check(conn, first.take_over).await?;
        return Ok(None);
    }
    let take_over = takes_over(conn, first.take_over);
    let life = life.clone();
    // The hold is made on that thread, so a connect that is dropped meanwhile lets go too.
    let opened = tokio::task::spawn_blocking(move || {
        let mut held = Held(None);
        let opened = desk().and_then(|mut desk| Some(desk.as_mut()?.open(&life, take_over)));
        let opened = opened.transpose().map(|dark| held.0 = dark.flatten());
        (held, opened)
    });
    let (held, opened) = opened.await?;
    match opened {
        Err(login) => Err(refuse(conn, login).await),
        Ok(()) => Ok(Some(held)),
    }
}

/// Closes `conn` with who is at the desk, as [`open`] does, unless the device may reach the login
/// there. For a session that shows no desktop and still sends input to it: a controller's alone,
/// or a speed test. It lifts no lock screen and holds none down. `asked` is its hello's
/// `take_over`.
pub(crate) async fn check(conn: &SessionLink, asked: bool) -> anyhow::Result<()> {
    if !pf_paths::seat::role().is_person_desk() {
        return Ok(());
    }
    let take_over = takes_over(conn, asked);
    let admitted = move || Some(desk()?.as_ref()?.admit(take_over).map(drop));
    match tokio::task::spawn_blocking(admitted).await? {
        Some(Err(login)) => Err(refuse(conn, login).await),
        _ => Ok(()),
    }
}

/// Whether the device behind `conn` gets a desktop that its person left unlocked.
fn takes_over(conn: &SessionLink, asked: bool) -> bool {
    let fp = crate::vdisplay::policy::fp_hex(conn.peer_fingerprint());
    crate::native::unlock::takes_over(asked, fp.as_deref())
}

/// Closes `conn` with who is at the desk, `login` when anybody is.
async fn refuse(conn: &SessionLink, login: Option<DeskLogin>) -> anyhow::Error {
    let reason = RejectReason::SeatUnavailable;
    let words = match &login {
        Some(login) => at_the_desk(&login.account),
        None => Said::new(&reason.message_id(), &reason.to_string()),
    };
    conn.refuse_said(reason.close_code(), &words).await;
    anyhow::anyhow!("the login at the desk is not this device's to open")
}

/// Puts the lock screen back if no stream is left. Blocking: it waits for the desktop to lock.
pub(crate) fn settle() {
    if let Some(desk) = desk().as_mut().and_then(|desk| desk.as_mut()) {
        desk.settle();
    }
}

/// [`settle`] as this host stops, whatever still runs.
pub(crate) fn close() {
    if let Some(desk) = desk().as_mut().and_then(|desk| desk.as_mut()) {
        desk.streams.clear();
        desk.settle();
    }
}

/// Stops this host [`pf_seats::unlock::GRACE_SECS`] after its last device left, and at once when
/// another user's session comes in front of the login. Every device then proves itself again
/// before the lock screen is lifted for it.
pub(crate) fn stop_when_left() {
    watch(|| {
        let _ = crate::native::stop_self();
    });
}

/// [`stop_when_left`], with `stop` for the host's own stop. A login behind another user's session
/// ends every session here first, with the close [`open`] refuses with. A login that is gone is
/// the supervisor's to act on. A lock screen that isn't back yet is asked for again each time.
pub(crate) fn watch(stop: fn()) {
    let watch = move || {
        let mut left = Instant::now();
        loop {
            // As often as the supervisor looks for a login at the desk (`linux/sync.rs`).
            std::thread::sleep(Duration::from_secs(2));
            let login = own_desk_login().filter(|login| login.state == DeskState::Background);
            if let Some(login) = login {
                tracing::info!("another user is in front of the login at the desk: stopping");
                let _ = BEHIND.set(login.account);
                crate::power::set_closing(true);
                // Each session says its close first, which takes 300 ms at most. The stop ends
                // the ones that are left.
                std::thread::sleep(Duration::from_millis(500));
                stop();
                return;
            }
            settle();
            let streams = || {
                desk().is_some_and(|desk| {
                    let desk = desk.as_ref();
                    desk.is_some_and(|desk| desk.streams.iter().any(|life| !life.stopping()))
                })
            };
            let here = streams()
                || !crate::session_status::snapshot().is_empty()
                || !crate::session_status::pads::snapshot().is_empty();
            if over(&mut left, here, Instant::now()) {
                tracing::info!("no device left at the desk: stopping");
                stop();
                return;
            }
        }
    };
    let spawned = std::thread::Builder::new()
        .name("desk-left".into())
        .spawn(watch);
    if let Err(error) = spawned {
        // Without the watch this host would keep the login open to its devices for good.
        tracing::error!(%error, "desk watch did not start: stopping");
        stop();
    }
}

/// Whether the last device `left` long enough ago at `now`. `here`: one is still there.
fn over(left: &mut Instant, here: bool, now: Instant) -> bool {
    if here {
        *left = now;
    }
    now.duration_since(*left) >= Duration::from_secs(pf_seats::unlock::GRACE_SECS as u64)
}

/// Who is at the desk, as the sessions here end for it: on a person's seat, the person who signed
/// in there, and on the host of their login at the desk, once another user came in front of it.
/// `None` on every other host, and when this one ends for another reason.
pub(crate) async fn signed_in() -> Option<Said> {
    if let Some(account) = BEHIND.get() {
        return Some(at_the_desk(account));
    }
    let role = pf_paths::seat::role();
    if !role.runs_seat_session() || !pf_paths::seat::own_account() {
        return None;
    }
    let login = tokio::task::spawn_blocking(own_desk_login).await.ok()??;
    Some(at_the_desk(&login.account))
}

fn at_the_desk(account: &str) -> Said {
    let id = "apierr_account_at_desk";
    let words =
        format!("{account} is signed in at the host itself. Try again once they have signed out.");
    Said::new(id, &words).param("account", account)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::SessionEndReason;
    use std::cell::{Cell, RefCell};

    thread_local! {
        static LOGIN: Cell<Option<DeskState>> = const { Cell::new(None) };
        /// Each ask of logind, and whether the mark was there.
        static ASKED: RefCell<Vec<(bool, bool)>> = const { RefCell::new(Vec::new()) };
        static MARK: RefCell<PathBuf> = RefCell::new(PathBuf::new());
        /// What the desk shows, step by step.
        static STEPS: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    fn step(what: &'static str) {
        STEPS.with_borrow_mut(|steps| steps.push(what));
    }

    /// Monitors kept dark, as [`Dark`] has them.
    struct Heads;

    impl Drop for Heads {
        fn drop(&mut self) {
            step("lit");
        }
    }

    /// A desk whose login is in `state` and follows each ask.
    fn desk_in(state: DeskState) -> (tempfile::TempDir, Desk) {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join(pf_paths::seat::DESK_LIFTED);
        LOGIN.set(Some(state));
        ASKED.take();
        STEPS.take();
        MARK.set(mark.clone());
        let machine = Machine {
            mark,
            login: || {
                Some(DeskLogin {
                    account: "ben".into(),
                    session: "7".into(),
                    state: LOGIN.get()?,
                })
            },
            set_lock: |session, lock| {
                assert_eq!(session, "7");
                let marked = MARK.with_borrow(|mark| mark.exists());
                ASKED.with_borrow_mut(|asked| asked.push((lock, marked)));
                step(if lock { "lock" } else { "unlock" });
                LOGIN.set(Some(if lock {
                    DeskState::Locked
                } else {
                    DeskState::Open
                }));
                true
            },
            keep_dark: || {
                step("dark");
                Some(Arc::new(Heads))
            },
        };
        let desk = Desk {
            streams: Vec::new(),
            lifted: None,
            dark: None,
            machine,
        };
        (folder, desk)
    }

    fn end(life: &Lifecycle) {
        life.end(SessionEndReason::HostEnded);
    }

    /// The lock screen goes for the first stream and is back after the last, its mark there for
    /// both asks. A second device meets a lock that this host lifted as a lock.
    #[test]
    fn a_locked_desk_opens_for_its_streams_and_locks_after_the_last() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let (one, two) = (Lifecycle::new(), Lifecycle::new());
        assert_eq!(desk.open(&one, false).map(drop), Ok(()));
        assert_eq!(LOGIN.get(), Some(DeskState::Open));
        let mark = std::fs::read_to_string(&desk.machine.mark).unwrap();
        assert_eq!(mark.trim(), "7");
        assert_eq!(desk.open(&two, false).map(drop), Ok(()));

        end(&one);
        desk.settle();
        assert_eq!(LOGIN.get(), Some(DeskState::Open), "one still streams");
        end(&two);
        desk.settle();
        desk.settle();
        assert_eq!(LOGIN.get(), Some(DeskState::Locked));
        assert_eq!(ASKED.take(), [(false, true), (true, true)]);
        assert!(!desk.machine.mark.exists());

        // The person came back and unlocked it: the host has no part in that.
        LOGIN.set(Some(DeskState::Open));
        assert!(desk.open(&Lifecycle::new(), false).is_err());
    }

    /// The monitors are dark before the unlock, and come on with the last holder's end, the lock
    /// screen back by then. A desk found unlocked has no hold.
    #[test]
    fn a_locked_desk_is_dark_before_its_lock_goes() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let (one, two) = (Lifecycle::new(), Lifecycle::new());
        let first = desk.open(&one, false).unwrap();
        let second = desk.open(&two, false).unwrap();
        assert!(second.is_some(), "the second stream holds them too");
        end(&one);
        desk.settle();
        drop(first);
        assert_eq!(STEPS.with_borrow(Vec::clone), ["dark", "unlock"]);
        end(&two);
        desk.settle();
        drop(second);
        assert_eq!(STEPS.take(), ["dark", "unlock", "lock", "lit"]);

        let (_folder, mut desk) = desk_in(DeskState::Open);
        assert!(desk.open(&Lifecycle::new(), true).unwrap().is_none());
        assert!(STEPS.take().is_empty());
    }

    /// An unlocked desktop needs the ask, and one behind another user's session never opens. The
    /// lock of either is left alone, also after a stream.
    #[test]
    fn a_desk_found_unlocked_is_left_as_found() {
        let (_folder, mut desk) = desk_in(DeskState::Open);
        let refused = desk.open(&Lifecycle::new(), false).map(drop).unwrap_err();
        assert_eq!(refused.unwrap().account, "ben");
        let life = Lifecycle::new();
        assert_eq!(desk.open(&life, true).map(drop), Ok(()));
        assert!(
            desk.open(&Lifecycle::new(), false).is_err(),
            "found unlocked, so a second device asks too"
        );
        end(&life);
        desk.settle();
        LOGIN.set(Some(DeskState::Background));
        assert!(desk.open(&Lifecycle::new(), true).is_err());
        LOGIN.set(None);
        assert_eq!(desk.open(&Lifecycle::new(), true).map(drop), Err(None));
        assert!(ASKED.take().is_empty());
        assert!(!desk.machine.mark.exists());
    }

    /// A controller alone reaches a locked desk, whose lock screen stays up for it.
    #[test]
    fn a_controller_reaches_a_locked_desk_and_lifts_nothing() {
        let (_folder, desk) = desk_in(DeskState::Locked);
        assert!(desk.admit(false).is_ok());
        assert_eq!(LOGIN.get(), Some(DeskState::Locked));
        assert!(ASKED.take().is_empty() && !desk.machine.mark.exists());
        assert!(desk.streams.is_empty() && desk.lifted.is_none());
    }

    /// A controller alone reaches an unlocked desk by the ask, or beside a stream that lifted the
    /// lock. It doesn't keep the lock down once that stream ended.
    #[test]
    fn a_controller_reaches_an_open_desk_by_the_ask_or_beside_a_stream() {
        let (_folder, desk) = desk_in(DeskState::Open);
        assert_eq!(desk.admit(false).unwrap_err().unwrap().account, "ben");
        assert!(desk.admit(true).is_ok());

        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let life = Lifecycle::new();
        desk.open(&life, false).unwrap();
        assert!(desk.admit(false).is_ok());
        end(&life);
        desk.settle();
        assert_eq!(LOGIN.get(), Some(DeskState::Locked));
    }

    /// A controller never reaches a desk while another user is in the foreground, not even with
    /// the ask or while this host holds the lock down.
    #[test]
    fn a_controller_never_reaches_a_desk_behind_another_user() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        desk.open(&Lifecycle::new(), false).unwrap();
        LOGIN.set(Some(DeskState::Background));
        for take_over in [false, true] {
            assert_eq!(desk.admit(take_over).unwrap_err().unwrap().account, "ben");
        }
    }

    /// A lock that didn't go back keeps its mark for the unit's own try, and one without a mark
    /// is never lifted.
    #[test]
    fn a_lock_is_lifted_only_behind_its_mark() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let life = Lifecycle::new();
        desk.open(&life, false).unwrap();
        desk.machine.set_lock = |_, _| false;
        end(&life);
        desk.settle();
        assert!(desk.machine.mark.exists());

        let (_folder, mut desk) = desk_in(DeskState::Locked);
        desk.machine.mark = "/nowhere/at/all".into();
        assert_eq!(desk.open(&Lifecycle::new(), false).map(drop), Ok(()));
        assert!(ASKED.take().is_empty(), "the stream shows the lock screen");
    }

    /// A desktop that locks late, or that nobody saw lock, keeps its mark: until then it is open
    /// because of this host, and a device gets it as it got the locked one. Once it was seen
    /// locked, an unlocked desktop is the person's again.
    #[test]
    fn a_lock_that_comes_late_keeps_its_mark_until_it_is_seen() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let life = Lifecycle::new();
        desk.open(&life, false).unwrap();
        desk.machine.set_lock = |_, _| true;
        end(&life);
        for unseen in [DeskState::Open, DeskState::Background] {
            LOGIN.set(Some(unseen));
            desk.settle();
            assert!(desk.machine.mark.exists(), "{unseen:?}");
        }
        LOGIN.set(None);
        desk.settle();
        assert!(desk.machine.mark.exists(), "logind gave no answer");
        LOGIN.set(Some(DeskState::Open));
        assert!(desk.admit(false).is_ok());

        LOGIN.set(Some(DeskState::Locked));
        desk.settle();
        assert!(!desk.machine.mark.exists());
        LOGIN.set(Some(DeskState::Open));
        assert!(desk.admit(false).is_err(), "the person unlocked it");
    }

    /// The mark of a login that is gone goes too, once logind shows the person's next one.
    #[test]
    fn a_login_that_is_gone_takes_its_mark_with_it() {
        let (_folder, mut desk) = desk_in(DeskState::Locked);
        let life = Lifecycle::new();
        desk.open(&life, false).unwrap();
        desk.machine.set_lock = |_, _| false;
        desk.machine.login = || {
            Some(DeskLogin {
                account: "ben".into(),
                session: "8".into(),
                state: DeskState::Open,
            })
        };
        end(&life);
        desk.settle();
        assert!(!desk.machine.mark.exists() && desk.lifted.is_none());
        assert!(desk.admit(false).is_err());
    }

    /// The refusal reads as its message does in the client's language.
    #[test]
    fn the_refusal_is_its_message() {
        let messages = include_str!("../../../../../l10n/messages/host/en.json");
        let messages: serde_json::Value = serde_json::from_str(messages).unwrap();
        let said = at_the_desk("ben");
        let message = messages[&said.id].as_str().unwrap();
        assert_eq!(message.replace("{account}", "ben"), said.text);
        assert_eq!(said.params, [("account".to_owned(), "ben".to_owned())]);
    }

    /// Ten minutes without a device end the host; a device that comes back starts them over.
    #[test]
    fn the_host_goes_ten_minutes_after_the_last_device() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut left = start;
        assert!(!over(&mut left, false, at(599)));
        assert!(!over(&mut left, true, at(599)));
        assert!(!over(&mut left, false, at(1198)));
        assert!(over(&mut left, false, at(1199)));
    }

    /// The owner's host, a seat's own session and every other host have no desk here, so none of
    /// them lifts a lock.
    #[test]
    fn only_a_person_s_desk_login_has_a_lock_to_lift() {
        use pf_paths::seat::{HostRole, SeatRole};
        for role in HostRole::ALL {
            let person = role == HostRole::Seat(SeatRole::PersonDesk);
            assert_eq!(role.is_person_desk(), person, "{role:?}");
        }
        assert!(desk().is_none(), "this process is no such host");
    }
}

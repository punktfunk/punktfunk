//! Who is logged in, read from `loginctl`. The supervisor uses it to tell whether a row's user
//! sits at the machine, and whether their login there is locked ([`desk_login`]).
//!
//! A row's headless session never has a logind seat. So a session of its user's that has one is
//! a physical login, and the physical login wins (`start.rs`, `sync.rs`).

use super::run;
use crate::backend::BackendError;

/// One logind session, as `loginctl show-session` reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LoginSession {
    pub id: String,
    pub user: String,
    /// Empty for a session with no seat: a headless one, or an SSH login.
    pub seat: String,
    pub class: String,
    pub remote: bool,
    pub state: String,
    pub uid: Option<u32>,
    /// `LockedHint`, which the desktop sets while its lock screen is up.
    pub locked: bool,
}

/// The login an account has open at the desk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeskLogin {
    pub account: String,
    /// Its logind session id.
    pub session: String,
    pub state: DeskState,
}

/// What an account's login at the desk is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskState {
    /// In the foreground, its lock screen up.
    Locked,
    /// In the foreground and unlocked.
    Open,
    /// Another user's session is in the foreground.
    Background,
}

/// Parses the blank-line-separated `Key=value` blocks `loginctl show-session` prints for several
/// sessions. A block with no id is dropped.
pub(super) fn parse_sessions(text: &str) -> Vec<LoginSession> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut s = LoginSession::default();
            for line in block.lines() {
                match line.split_once('=') {
                    Some(("Id", v)) => s.id = v.to_owned(),
                    Some(("Name", v)) => s.user = v.to_owned(),
                    Some(("Seat", v)) => s.seat = v.to_owned(),
                    Some(("Class", v)) => s.class = v.to_owned(),
                    Some(("Remote", v)) => s.remote = v == "yes",
                    Some(("State", v)) => s.state = v.to_owned(),
                    Some(("User", v)) => s.uid = v.parse().ok(),
                    Some(("LockedHint", v)) => s.locked = v == "yes",
                    _ => {}
                }
            }
            (!s.id.is_empty()).then_some(s)
        })
        .collect()
}

/// Every session on the box.
pub(super) fn sessions() -> Result<Vec<LoginSession>, BackendError> {
    let listed = run(
        "loginctl_failed",
        "loginctl",
        &["list-sessions", "--no-legend"],
    )?;
    let ids: Vec<&str> = listed
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["show-session", "-p", "Id", "-p", "Name", "-p", "User"];
    args.extend(["-p", "Seat", "-p", "Class", "-p", "Remote", "-p", "State"]);
    args.extend(["-p", "LockedHint"]);
    args.extend(ids);
    run("loginctl_failed", "loginctl", &args).map(|text| parse_sessions(&text))
}

/// `account`'s session at the machine: a seat, the `user` class, not remote, not on its way out,
/// and not `own`, the id of the session the account's seat unit holds. With several, one in the
/// foreground counts first, and of those an unlocked one.
pub(super) fn desk_login(
    sessions: &[LoginSession],
    account: &str,
    own: Option<&str>,
) -> Option<DeskLogin> {
    let state = |s: &LoginSession| match (s.state.as_str(), s.locked) {
        ("active", false) => DeskState::Open,
        ("active", true) => DeskState::Locked,
        _ => DeskState::Background,
    };
    let here = sessions.iter().filter(|s| {
        s.user == account
            && !s.seat.is_empty()
            && s.class == "user"
            && !s.remote
            && s.state != "closing"
            && Some(s.id.as_str()) != own
    });
    let login = here.min_by_key(|s| match state(s) {
        DeskState::Open => 0,
        DeskState::Locked => 1,
        DeskState::Background => 2,
    })?;
    Some(DeskLogin {
        account: account.to_owned(),
        session: login.id.clone(),
        state: state(login),
    })
}

/// [`desk_login`] of `account` now.
pub(super) fn desk_login_of(account: &str) -> Result<Option<DeskLogin>, BackendError> {
    let own = own_session(account);
    Ok(desk_login(&sessions()?, account, own.as_deref()))
}

/// [`desk_login`] of each of `accounts` that has one now. None where logind doesn't answer.
pub fn desk_logins(accounts: &[String]) -> Vec<DeskLogin> {
    let all = sessions().unwrap_or_default();
    let login = |account: &String| desk_login(&all, account, own_session(account).as_deref());
    accounts.iter().filter_map(login).collect()
}

/// The login that the user of this process has open at the desk now.
pub fn own_desk_login() -> Option<DeskLogin> {
    let uid = rustix::process::getuid().as_raw();
    let all = sessions().ok()?;
    let account = &all.iter().find(|s| s.uid == Some(uid))?.user;
    desk_login(&all, account, own_session(account).as_deref())
}

/// Asks logind to put up the lock screen of `session` (`lock`), or to lift it. The session's own
/// user needs no other right for it.
pub fn set_lock(session: &str, lock: bool) -> Result<(), BackendError> {
    let verb = if lock {
        "lock-session"
    } else {
        "unlock-session"
    };
    run("loginctl_failed", "loginctl", &[verb, session]).map(drop)
}

/// Whether logind has the session class `user-early`. systemd 256 brought it together with the
/// property that is read here. This asks the logind that runs, because after an update of systemd
/// the installed version can be newer.
pub(super) fn knows_user_early() -> bool {
    let property = [
        "get-property",
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "SleepOperation",
    ];
    run("busctl_failed", "busctl", &property).is_ok()
}

/// The id the seat's runner recorded for its own session, when it has one. The runner's
/// directory is the seat user's, so the file is opened without following or blocking.
pub(super) fn own_session(account: &str) -> Option<String> {
    let path = super::session::runtime_dir(account).join("session");
    let (bytes, _) = super::safe_open::read(&path, 64).ok()??;
    let text = String::from_utf8(bytes).ok()?;
    let id = text.trim();
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owner's headless session (no seat), the same user's physical one, the greeter, an SSH
    /// login and a session that is closing, as `show-session` prints them.
    const LISTING: &str = "\
Id=9
Name=owner
Seat=
Class=user
Remote=no
State=active

Id=16
Name=owner
Seat=seat0
Class=user
Remote=no
State=active

Id=c1
Name=sddm
Seat=seat0
Class=greeter
Remote=no
State=active

Id=21
Name=owner
Seat=
Class=user
Remote=yes
State=active

Id=30
Name=ben
Seat=seat0
Class=user
Remote=no
State=closing
";

    #[test]
    fn show_session_blocks_parse_one_session_each() {
        let all = parse_sessions(LISTING);
        assert_eq!(all.len(), 5);
        assert_eq!(all[1].id, "16");
        assert_eq!(all[1].seat, "seat0");
        assert!(all[3].remote);
        assert!(parse_sessions("").is_empty());
        assert!(parse_sessions("Name=x\nSeat=\n").is_empty());
    }

    /// Only a seat, the `user` class, a local login and a live session count; the row's own
    /// session never does.
    #[test]
    fn the_owner_is_at_the_desk_only_for_a_physical_login() {
        let all = parse_sessions(LISTING);
        let at_the_desk = |all: &[_], who, own| desk_login(all, who, own).is_some();
        assert!(at_the_desk(&all, "owner", Some("9")));
        assert!(at_the_desk(&all, "owner", None));
        let headless_only: Vec<_> = all
            .iter()
            .filter(|s| s.id == "9" || s.id == "21" || s.id == "c1")
            .cloned()
            .collect();
        assert!(!at_the_desk(&headless_only, "owner", Some("9")));
        assert!(!at_the_desk(&all, "ben", None), "a closing session is gone");
        assert!(
            !at_the_desk(&all, "sddm", None),
            "the greeter is not a user class"
        );
        let physical_is_own: Vec<_> = all.iter().filter(|s| s.id == "16").cloned().collect();
        assert!(!at_the_desk(&physical_is_own, "owner", Some("16")));
    }

    /// A login's state is its foreground and its lock screen. A second login of the same user in
    /// the foreground counts before one behind it, and an unlocked one before a locked one.
    #[test]
    fn a_login_at_the_desk_is_locked_open_or_behind_another_user() {
        let login = |id: &str, state: &str, locked: &str| {
            format!(
                "Id={id}\nName=ben\nUser=1500\nSeat=seat0\nClass=user\nRemote=no\nState={state}\n\
                 LockedHint={locked}\n\n"
            )
        };
        let state = |listing: String| {
            let login = desk_login(&parse_sessions(&listing), "ben", None)?;
            Some((login.session, login.state))
        };
        let table = [
            (login("3", "active", "yes"), "3", DeskState::Locked),
            (login("3", "active", "no"), "3", DeskState::Open),
            (login("3", "online", "no"), "3", DeskState::Background),
            (login("3", "online", "yes"), "3", DeskState::Background),
            (
                login("3", "online", "yes") + &login("4", "active", "yes"),
                "4",
                DeskState::Locked,
            ),
            (
                login("3", "active", "yes") + &login("4", "active", "no"),
                "4",
                DeskState::Open,
            ),
        ];
        for (listing, session, want) in table {
            assert_eq!(
                state(listing.clone()),
                Some((session.into(), want)),
                "{listing}"
            );
        }
        assert_eq!(state(login("3", "closing", "no")), None);
        let all = parse_sessions(&login("3", "active", "no"));
        assert_eq!(all[0].uid, Some(1500));
    }

    /// A FIFO for the runner's session file answers at once. The file lives under `/run`, so
    /// where that can't be written this checks nothing.
    #[test]
    fn a_fifo_for_the_session_file_does_not_block() {
        use super::super::safe_open::tests::{fifo, within};
        let account = format!("pftest{}", std::process::id());
        let dir = super::super::session::runtime_dir(&account);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        fifo(&dir.join("session"));
        let found = within(move || own_session(&account));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, Some(None), "blocked on the session file");
    }

    /// An older logind has neither the class nor the property.
    #[test]
    fn user_early_is_known_where_logind_has_its_property() {
        for (exit, known) in [(0, true), (1, false)] {
            let _fake = super::super::fake::install(move |_, _| (exit, String::new()));
            assert_eq!(knows_user_early(), known);
        }
    }
}

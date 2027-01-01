//! A seat host that is alive and answers nothing, ended by the next start of its seat, or by the
//! next device that joins a person's seat.
//!
//! Such a host still holds its management port, so its seat reads as running, and only a host
//! that exits is started again. A start of a row that is up asks the host first
//! ([`LinuxBackend::end_silent_host`]), and so does a device that was let onto a person's row
//! that runs, which no start reaches ([`LinuxBackend::restart_silent_host`]). Silence through
//! every try of [`silent`] ends the host, and what started it starts the next one:
//! `seat-session` for a seat's unit ([`ask_runner`]), systemd for a host in the user's own login
//! at the machine ([`end_desk_host`]).
//!
//! Nothing else asks: no timer, no status read, and not the starts the supervisor makes for
//! itself when it comes up ([`crate::backend::PlatformBackend::startup_over`]).

use super::{accounts, desk, err, run, session, LinuxBackend};
use crate::backend::{BackendError, PlatformBackend as _};
use crate::model::{RuntimeState, Seat};
use std::io::{ErrorKind, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How often a host is asked before it counts as silent. One answer is enough.
const TRIES: u32 = 3;
/// How long one try waits. A host that works answers within 20 ms.
const TRY: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 2_000 });
/// A host younger than this is never ended: a host that just started is silent for its first
/// seconds, up to five where measured, and a second dial must not end it. The rest is room for a
/// slow disk. `seat-session` holds the same number for its own host.
const SETTLED: Duration = Duration::from_secs(30);
/// How many times a silent host's end is asked for. Six seconds of silence come before each, so
/// the last finds a host older than [`SETTLED`] whatever its age when the start began.
const ROUNDS: u32 = 6;

/// The port speaks TLS, and a TLS server answers these bytes with an alert.
pub(super) const REQUEST: &[u8; 18] = b"GET / HTTP/1.0\r\n\r\n";

/// Whether every one of [`TRIES`] requests to `port` on the loopback goes unanswered. Only a
/// timeout is silence: a refused connect, a reset and an end are each a process that acts, or none.
/// The end of any child process can interrupt the read, which `read_exact` then repeats.
fn silent(port: u16) -> bool {
    let host = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let ask = || {
        let mut stream = TcpStream::connect_timeout(&host, TRY)?;
        stream.set_read_timeout(Some(TRY))?;
        stream.write_all(REQUEST)?;
        stream.read_exact(&mut [0; 1])
    };
    (0..TRIES).all(|_| {
        ask().is_err_and(|e| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
    })
}

/// Asks the runner of `seat`'s unit to end its host and start the next. The signal goes to the
/// unit's main process alone: `seat-session`, or the login helper, which forwards it. Bash ignores
/// SIGQUIT where no trap is set, so a runner without the trap keeps its desktop.
pub(super) fn ask_runner(seat: &Seat) -> Result<(), BackendError> {
    let unit = session::unit(&seat.account);
    let args = ["kill", "--kill-who=main", "--signal=QUIT", &unit];
    run("systemctl_failed", "systemctl", &args).map(drop)
}

/// Ends the host that is `unit` in the login of `seat`'s user at the machine, once it is
/// [`SETTLED`]. It is its unit's main process, and `Restart=on-failure` starts the next. A host
/// whose age can't be read stays. A lock screen it lifted goes back up first.
pub(super) fn end_desk_host(seat: &Seat, unit: &str) -> Result<(), BackendError> {
    let shown = user_systemctl(&seat.account, &["show", "-p", "MainPID", "--value", unit])?;
    if age(shown.trim()).is_none_or(|age| age < SETTLED) {
        return Ok(());
    }
    desk::lock_lifted(seat);
    let kill = ["kill", "--kill-who=main", "--signal=KILL", unit];
    user_systemctl(&seat.account, &kill).map(drop)
}

/// `systemctl --user <args>` as `account`, on its own user manager.
fn user_systemctl(account: &str, args: &[&str]) -> Result<String, BackendError> {
    let user = accounts::lookup(account)?.ok_or_else(|| err("no_such_user", "no such user"))?;
    let (uid, gid) = (user.uid.to_string(), user.gid.to_string());
    let runtime = format!("XDG_RUNTIME_DIR=/run/user/{uid}");
    let ids = ["--reuid", &uid, "--regid", &gid, "--init-groups"];
    let all = [&ids[..], &["env", &runtime, "systemctl", "--user"], args].concat();
    run("systemctl_failed", "setpriv", &all)
}

/// How long process `pid` has run. Its start is field 22 of `stat`, in hundredths of a second on
/// the clock `/proc/uptime` shows. The name in field 2 may hold spaces and parentheses.
fn age(pid: &str) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut after_name = stat.rsplit_once(')')?.1.split_whitespace();
    let started: f64 = after_name.nth(19)?.parse().ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let up: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64(up - started / 100.0).ok()
}

impl LinuxBackend {
    /// Ends the host of `seat`, a row that is up, when it is silent, and returns once it is gone;
    /// the caller then waits for the next host as for any start. `end` asks for the end and may
    /// leave a young host be, so a host still silent is asked for again. A stop counted since
    /// `asked` ends the wait. A listener of another user is not this row's host. `false` when no
    /// end was asked for.
    pub(super) fn end_silent_host(
        &self,
        seat: &Seat,
        asked: u64,
        end: fn(&Seat) -> Result<(), BackendError>,
    ) -> Result<bool, BackendError> {
        if !self.inner.startup_over.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let hangs =
            || silent(seat.mgmt_port) && self.serving(seat) && self.stops(&seat.id) == asked;
        if !hangs() {
            return Ok(false);
        }
        for _ in 0..ROUNDS {
            tracing::warn!(account = %seat.account, port = seat.mgmt_port, "seat host answers nothing");
            end(seat)?;
            if !hangs() {
                return Ok(true);
            }
        }
        Err(err(
            "start_timeout",
            "the seat's host answers nothing and did not end",
        ))
    }

    /// Restarts the host of `seat`, a person's row that runs, when it is silent, and returns once
    /// the next one listens. The caller let the device in. `false` when the host stayed. A
    /// restart that fails stops nothing: the person's desktop is in that session.
    pub(super) fn restart_silent_host(&self, seat: &Seat) -> Result<bool, BackendError> {
        let asked = self.stops(&seat.id);
        let end: fn(&Seat) -> Result<(), BackendError> = if desk::up(&seat.id) {
            |seat| end_desk_host(seat, &desk::unit(&seat.id))
        } else {
            ask_runner
        };
        if !self.end_silent_host(seat, asked, end)? {
            return Ok(false);
        }
        let up = [RuntimeState::Running, RuntimeState::Starting];
        self.wait_port(seat, asked, || {
            self.status(seat).is_ok_and(|s| up.contains(&s.state))
        })?;
        Ok(true)
    }
}

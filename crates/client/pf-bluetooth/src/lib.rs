//! Bluetooth for the console's board: search for game controllers, pair one, turn one off,
//! forget one, and switch the adapter on. Here "pair" means Bluetooth pairing, not a device
//! pairing with a host.
//!
//! [`Bluetooth`] is a handle to one worker thread, because the system calls block. Every call
//! returns at once; [`Bluetooth::snapshot`] shows what the worker last saw.
//!
//! - The search is a heartbeat: the board renews [`Bluetooth::scan`] every 2 s, and the search
//!   ends 5 s after the last renewal, and always after 60 s.
//! - A controller is named by a [`DeviceId`], never by its address. The address is private: it
//!   never reaches a log line, the console or an error.
//! - Linux speaks to BlueZ and Windows to WinRT. Every other target reports
//!   [`Adapter::Unsupported`], so callers need no `cfg`.
//!
//! The pure rules (the controller filter, the heartbeat, the adapter state) live in `filter` and
//! `state` and test on any OS.

mod filter;
mod state;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use std::hash::BuildHasher;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub use filter::Family;

/// How often a [`Bluetooth::snapshot`] call may ask the worker to read the adapter again.
const REFRESH: Duration = Duration::from_secs(2);

/// One Bluetooth device, in a form that does not reveal its address. Stable for the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(u64);

impl DeviceId {
    /// The id of the device at `address`, in any case and with any separator (`:`, `-`, `_`).
    /// A connected controller's serial is often its address: this turns it into the id
    /// [`Bluetooth::turn_off`] and [`Bluetooth::forget`] take. `None` unless 12 hex digits.
    pub fn from_address(address: &str) -> Option<DeviceId> {
        let hex: String = address
            .chars()
            .filter(|c| !matches!(c, ':' | '-' | '_'))
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        // A keyed hash with a key drawn once per process: the id cannot be turned back into
        // the address, and it means nothing in another process.
        static KEY: OnceLock<std::hash::RandomState> = OnceLock::new();
        Some(DeviceId(KEY.get_or_init(Default::default).hash_one(hex)))
    }

    /// The id as text a command can carry: sixteen hex digits that mean nothing outside this
    /// process. [`DeviceId::from_token`] reads it back.
    pub fn token(self) -> String {
        format!("{:016x}", self.0)
    }

    /// The id a [`DeviceId::token`] names. `None` for text that is not a token.
    pub fn from_token(token: &str) -> Option<DeviceId> {
        if token.len() != 16 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(token, 16).ok().map(DeviceId)
    }
}

/// The adapter, as the board describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    /// This target has no Bluetooth backend.
    Unsupported,
    /// No adapter, or no Bluetooth service on the system.
    NoAdapter,
    /// The adapter is switched off; [`Bluetooth::power_on`] switches it on.
    Off,
    On,
    /// The Flatpak sandbox does not let the app reach BlueZ.
    NoSandboxName,
    /// On, and searching for controllers.
    Searching,
}

/// A controller in pairing mode that the search saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub id: DeviceId,
    pub name: String,
    /// Which pair gesture the board shows.
    pub family: Family,
}

/// The newest pair the worker ran, and how far it got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub id: DeviceId,
    pub step: PairStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairStep {
    Pairing,
    Connecting,
    Done,
    Failed,
}

/// What the worker last saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub adapter: Adapter,
    /// Controllers found by the running search, by name. Empty while no search runs.
    pub found: Vec<Found>,
    pub pair: Option<Pair>,
}

// Only a backend reads a command; the stub drops its receiver.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
enum Cmd {
    Scan(bool),
    Pair(DeviceId),
    TurnOff(DeviceId),
    Forget(DeviceId),
    PowerOn,
    Refresh,
}

struct Shared {
    snapshot: Snapshot,
    /// When a snapshot call last asked the worker to read again.
    asked: Option<Instant>,
}

/// A handle to the Bluetooth worker. Clones share the worker; it stops with the last clone.
#[derive(Clone)]
pub struct Bluetooth {
    tx: mpsc::Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
}

impl Bluetooth {
    /// Starts the worker. Nothing searches until [`Bluetooth::scan`].
    pub fn start() -> Bluetooth {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared {
            snapshot: Snapshot {
                adapter: backend::FIRST,
                found: Vec::new(),
                pair: None,
            },
            asked: None,
        }));
        backend::spawn(shared.clone(), rx);
        Bluetooth { tx, shared }
    }

    /// Renews the search with `true`; ends it at once with `false`. Once 60 s have passed,
    /// renewals do nothing until 5 s pass without one, or until `scan(false)`.
    pub fn scan(&self, on: bool) {
        self.send(Cmd::Scan(on));
    }

    /// Pairs a found controller, trusts it and connects it. [`Snapshot::pair`] follows it, and
    /// names this pair as [`PairStep::Pairing`] from the moment of the call, so the last pair's
    /// outcome never reads as this one's.
    pub fn pair(&self, id: DeviceId) {
        lock(&self.shared).snapshot.pair = Some(Pair {
            id,
            step: PairStep::Pairing,
        });
        self.send(Cmd::Pair(id));
    }

    /// Disconnects the controller, which turns it off.
    pub fn turn_off(&self, id: DeviceId) {
        self.send(Cmd::TurnOff(id));
    }

    /// Removes the controller's pairing from the system.
    pub fn forget(&self, id: DeviceId) {
        self.send(Cmd::Forget(id));
    }

    /// Switches the adapter on.
    pub fn power_on(&self) {
        self.send(Cmd::PowerOn);
    }

    /// What the worker last saw. A call more than 2 s after the last one also asks the worker
    /// to read the adapter again, so nothing is read while nobody looks.
    pub fn snapshot(&self) -> Snapshot {
        let mut shared = lock(&self.shared);
        let now = Instant::now();
        if shared
            .asked
            .is_none_or(|t| now.saturating_duration_since(t) >= REFRESH)
        {
            shared.asked = Some(now);
            self.send(Cmd::Refresh);
        }
        shared.snapshot.clone()
    }

    fn send(&self, cmd: Cmd) {
        // A worker that is gone has nothing left to do.
        let _ = self.tx.send(cmd);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(windows)]
use self::windows as backend;
#[cfg(target_os = "linux")]
use linux as backend;

#[cfg(not(any(target_os = "linux", windows)))]
mod backend {
    use super::{Adapter, Cmd, Shared};
    use std::sync::{mpsc, Arc, Mutex};

    pub(crate) const FIRST: Adapter = Adapter::Unsupported;

    pub(crate) fn spawn(_: Arc<Mutex<Shared>>, _: mpsc::Receiver<Cmd>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_gives_one_id_in_any_spelling() {
        let id = DeviceId::from_address("0A:0B:0C:0D:0E:0F");
        assert!(id.is_some());
        assert_eq!(id, DeviceId::from_address("0a-0b-0c-0d-0e-0f"));
        assert_eq!(id, DeviceId::from_address("0A_0B_0C_0D_0E_0F"));
        assert_ne!(id, DeviceId::from_address("0A:0B:0C:0D:0E:10"));
    }

    #[test]
    fn an_id_survives_its_token_and_a_stray_string_is_no_token() {
        let id = DeviceId::from_address("0A:0B:0C:0D:0E:0F").unwrap();
        assert_eq!(id.token().len(), 16);
        assert_eq!(DeviceId::from_token(&id.token()), Some(id));
        for stray in ["", "0A:0B:0C:0D:0E:0F", "xyz", "0123456789abcdeg"] {
            assert_eq!(DeviceId::from_token(stray), None, "{stray}");
        }
    }

    #[test]
    fn a_serial_that_is_no_address_has_no_id() {
        for serial in [
            "",
            "0A:0B:0C:0D:0E",
            "0A:0B:0C:0D:0E:0F:10",
            "0A:0B:0C:0D:0E:0G",
        ] {
            assert_eq!(DeviceId::from_address(serial), None, "{serial}");
        }
    }

    /// A handle over a worker that never answers, to read what a call alone leaves behind.
    fn silent() -> Bluetooth {
        let (tx, _rx) = mpsc::channel();
        let snapshot = Snapshot {
            adapter: Adapter::On,
            found: Vec::new(),
            pair: None,
        };
        let shared = Shared {
            snapshot,
            asked: Some(Instant::now()),
        };
        Bluetooth {
            tx,
            shared: Arc::new(Mutex::new(shared)),
        }
    }

    #[test]
    fn a_new_pair_reads_as_pairing_before_the_worker_answers() {
        let bt = silent();
        let (a, b) = (
            DeviceId::from_address("0A:0B:0C:0D:0E:0F").unwrap(),
            DeviceId::from_address("0A:0B:0C:0D:0E:10").unwrap(),
        );
        lock(&bt.shared).snapshot.pair = Some(Pair {
            id: a,
            step: PairStep::Failed,
        });
        bt.pair(b);
        let pair = bt.snapshot().pair;
        assert_eq!(
            pair,
            Some(Pair {
                id: b,
                step: PairStep::Pairing
            }),
            "the last pair's failure is not this one's"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_target_without_a_backend_says_unsupported() {
        let bt = Bluetooth::start();
        bt.scan(true);
        bt.power_on();
        let snap = bt.snapshot();
        assert_eq!(snap.adapter, Adapter::Unsupported);
        assert!(snap.found.is_empty() && snap.pair.is_none());
    }
}

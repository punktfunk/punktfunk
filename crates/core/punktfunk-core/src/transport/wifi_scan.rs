//! Hears this device's Wi-Fi scans. While the radio scans other channels it is away from its
//! access point, so nothing arrives: a scan reads as receive gaps a second apart for several
//! seconds. The kernel announces each scan on nl80211's `scan` group, which any process may
//! join. Linux only; every other platform never starts a watch.
//!
//! A watch can hear a scan and name it. Stopping one needs `CAP_NET_ADMIN`.

// Crate-wide deny(unsafe_code) carve-out (lib.rs): one `setsockopt` that joins the group.
#![allow(unsafe_code)]
// Off Linux nothing listens, and only the tests read the parsers.
#![cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const NL_HEADER: usize = 16;
const GENL_HEADER: usize = 4;
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const CTRL_ATTR_MCAST_GROUPS: u16 = 7;
const CTRL_ATTR_MCAST_GRP_NAME: u16 = 1;
const CTRL_ATTR_MCAST_GRP_ID: u16 = 2;
const NL80211_CMD_TRIGGER_SCAN: u8 = 33;
const NL80211_CMD_NEW_SCAN_RESULTS: u8 = 34;
const NL80211_CMD_SCAN_ABORTED: u8 = 35;
const NL80211_ATTR_IFINDEX: u16 = 3;
/// No driver scans this long: past it a scan whose end went unheard counts as over.
const SCAN_MAX_MS: u64 = 30_000;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Each netlink message in `b` as its type and payload. Stops at the first short one.
fn messages<'a>(mut b: &'a [u8]) -> impl Iterator<Item = (u16, &'a [u8])> + 'a {
    std::iter::from_fn(move || {
        let len = u32_at(b, 0)? as usize;
        let kind = u16_at(b, 4)?;
        let body = b.get(NL_HEADER..len)?;
        b = b.get((len + 3) & !3..).unwrap_or(&[]);
        Some((kind, body))
    })
}

/// Each attribute in `b` as its type, without the nested and byte-order flags, and its value.
fn attrs<'a>(mut b: &'a [u8]) -> impl Iterator<Item = (u16, &'a [u8])> + 'a {
    std::iter::from_fn(move || {
        let len = u16_at(b, 0)? as usize;
        let kind = u16_at(b, 2)? & 0x3fff;
        let value = b.get(4..len)?;
        b = b.get((len + 3) & !3..).unwrap_or(&[]);
        Some((kind, value))
    })
}

/// The request for nl80211's family record.
fn family_request() -> Vec<u8> {
    let name = b"nl80211\0";
    let len = NL_HEADER + GENL_HEADER + 4 + name.len();
    let mut m = Vec::with_capacity(len);
    m.extend((len as u32).to_ne_bytes());
    m.extend(GENL_ID_CTRL.to_ne_bytes());
    m.extend(1u16.to_ne_bytes()); // NLM_F_REQUEST
    m.extend([0; 8]); // sequence, port
    m.extend([CTRL_CMD_GETFAMILY, 1, 0, 0]);
    m.extend((4 + name.len() as u16).to_ne_bytes());
    m.extend(CTRL_ATTR_FAMILY_NAME.to_ne_bytes());
    m.extend(name);
    m
}

/// nl80211's family id and its `scan` group id, from the answer to [`family_request`].
fn family(reply: &[u8]) -> Option<(u16, u32)> {
    let (_, body) = messages(reply).find(|(kind, _)| *kind == GENL_ID_CTRL)?;
    let (mut id, mut scan) = (None, None);
    for (kind, value) in attrs(body.get(GENL_HEADER..)?) {
        match kind {
            CTRL_ATTR_FAMILY_ID => id = u16_at(value, 0),
            CTRL_ATTR_MCAST_GROUPS => {
                for (_, group) in attrs(value) {
                    let named = |k| attrs(group).find(|(kind, _)| *kind == k).map(|(_, v)| v);
                    if named(CTRL_ATTR_MCAST_GRP_NAME) == Some(b"scan\0") {
                        scan = named(CTRL_ATTR_MCAST_GRP_ID).and_then(|v| u32_at(v, 0));
                    }
                }
            }
            _ => {}
        }
    }
    Some((id?, scan?))
}

/// Each scan event in `b` for interface `ifindex`: `true` a scan began, `false` one ended.
fn events<'a>(b: &'a [u8], family: u16, ifindex: u32) -> impl Iterator<Item = bool> + 'a {
    messages(b)
        .filter(move |(kind, _)| *kind == family)
        .filter_map(move |(_, body)| {
            let began = match *body.first()? {
                NL80211_CMD_TRIGGER_SCAN => true,
                NL80211_CMD_NEW_SCAN_RESULTS | NL80211_CMD_SCAN_ABORTED => false,
                _ => return None,
            };
            let (_, on) =
                attrs(body.get(GENL_HEADER..)?).find(|(k, _)| *k == NL80211_ATTR_IFINDEX)?;
            (u32_at(on, 0)? == ifindex).then_some(began)
        })
}

struct State {
    epoch: Instant,
    /// When the running scan began, in ms after `epoch` plus one; 0 while none runs.
    began_ms: AtomicU64,
    /// When the last scan ended, on the same clock; 0 before the first end.
    ended_ms: AtomicU64,
    started: AtomicU32,
    /// Which scan last stalled the stream, counted from 1; 0 for none.
    stalled: AtomicU32,
}

impl State {
    fn new(epoch: Instant) -> State {
        State {
            epoch,
            began_ms: AtomicU64::new(0),
            ended_ms: AtomicU64::new(0),
            started: AtomicU32::new(0),
            stalled: AtomicU32::new(0),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64 + 1
    }

    fn note(&self, began: bool, iface: &str) {
        let now = self.now_ms();
        if began {
            self.began_ms.store(now, Ordering::Relaxed);
            self.started.fetch_add(1, Ordering::Relaxed);
            tracing::info!(iface, "wifi scan started");
        } else {
            let was = self.began_ms.swap(0, Ordering::Relaxed);
            self.ended_ms.store(now, Ordering::Relaxed);
            if was != 0 {
                tracing::info!(iface, ms = now - was, "wifi scan finished");
            }
        }
    }
}

/// A watch on one Wi-Fi interface's scans. Its thread ends within a second of the drop.
pub struct ScanWatch(Arc<State>);

impl ScanWatch {
    /// Watch `iface`. `None` off Linux, and where the kernel has no nl80211 or refuses the
    /// socket: then nothing is known about scans.
    pub fn start(iface: &str) -> Option<ScanWatch> {
        let state = Arc::new(State::new(Instant::now()));
        #[cfg(target_os = "linux")]
        if linux::listen(iface, Arc::downgrade(&state)).is_some() {
            return Some(ScanWatch(state));
        }
        let _ = (iface, state);
        None
    }

    /// Whether a scan runs now.
    pub fn running(&self) -> bool {
        let began = self.0.began_ms.load(Ordering::Relaxed);
        began != 0 && self.0.now_ms() - began < SCAN_MAX_MS
    }

    /// The stream just went silent. `true` when a scan runs, which then counts as having
    /// stalled the stream.
    pub fn note_gap(&self) -> bool {
        let running = self.running();
        if running {
            let scan = self.0.started.load(Ordering::Relaxed);
            self.0.stalled.store(scan, Ordering::Relaxed);
        }
        running
    }

    /// Which scan last stalled the stream, counted from 1; 0 while none has. A change means
    /// another scan did.
    pub fn stalled(&self) -> u32 {
        self.0.stalled.load(Ordering::Relaxed)
    }

    /// Whether a scan stalled the stream and the last scan ended within `fresh`. A scan whose
    /// end went unheard never counts.
    pub fn just_over(&self, fresh: Duration) -> bool {
        let ended = self.0.ended_ms.load(Ordering::Relaxed);
        self.stalled() != 0
            && !self.running()
            && ended != 0
            && self.0.now_ms().saturating_sub(ended) < fresh.as_millis() as u64
    }

    /// This device scans no more: no scan counts as having stalled the stream until another
    /// one does.
    pub fn stopped(&self) {
        self.0.stalled.store(0, Ordering::Relaxed);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{events, family, family_request, State};
    use socket2::{Domain, Protocol, Socket, Type};
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::sync::Weak;
    use std::time::Duration;

    /// Join nl80211's `scan` group and start the thread that feeds `state`.
    pub(super) fn listen(iface: &str, state: Weak<State>) -> Option<()> {
        let index = std::fs::read_to_string(format!("/sys/class/net/{iface}/ifindex")).ok()?;
        let ifindex: u32 = index.trim().parse().ok()?;
        let sock = Socket::new(
            Domain::from(libc::AF_NETLINK),
            Type::from(libc::SOCK_RAW),
            Some(Protocol::from(libc::NETLINK_GENERIC)),
        )
        .ok()?;
        // The thread looks for the drop between reads.
        sock.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        sock.send(&family_request()).ok()?;
        let mut buf = vec![0u8; 16 * 1024];
        let n = (&sock).read(&mut buf).ok()?;
        let (family, group) = family(&buf[..n])?;
        // SAFETY: `sock` is an open socket and the option value is one `u32` read during the
        // call.
        let joined = unsafe {
            libc::setsockopt(
                sock.as_raw_fd(),
                libc::SOL_NETLINK,
                libc::NETLINK_ADD_MEMBERSHIP,
                std::ptr::from_ref(&group).cast(),
                size_of::<u32>() as libc::socklen_t,
            )
        };
        if joined != 0 {
            return None;
        }
        let iface = iface.to_owned();
        std::thread::Builder::new()
            .name("pf-wifi-scan".into())
            .spawn(move || loop {
                let n = match (&sock).read(&mut buf) {
                    Ok(n) => n,
                    // A timeout, or events the kernel dropped on a full queue.
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) || e.raw_os_error() == Some(libc::ENOBUFS) =>
                    {
                        0
                    }
                    Err(_) => return,
                };
                let Some(state) = state.upgrade() else { return };
                for began in events(&buf[..n], family, ifindex) {
                    state.note(began, &iface);
                }
            })
            .ok()?;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(kind: u16, value: &[u8]) -> Vec<u8> {
        let mut a = Vec::new();
        a.extend((4 + value.len() as u16).to_ne_bytes());
        a.extend(kind.to_ne_bytes());
        a.extend(value);
        a.resize((a.len() + 3) & !3, 0);
        a
    }

    fn message(kind: u16, cmd: u8, attrs: &[u8]) -> Vec<u8> {
        let mut m = Vec::new();
        m.extend(((NL_HEADER + GENL_HEADER + attrs.len()) as u32).to_ne_bytes());
        m.extend(kind.to_ne_bytes());
        m.extend([0; 10]);
        m.extend([cmd, 1, 0, 0]);
        m.extend(attrs);
        m
    }

    fn group(name: &[u8], id: u32) -> Vec<u8> {
        let inner = [
            attr(CTRL_ATTR_MCAST_GRP_NAME, name),
            attr(CTRL_ATTR_MCAST_GRP_ID, &id.to_ne_bytes()),
        ];
        attr(1 | 0x8000, &inner.concat())
    }

    #[test]
    fn the_family_answer_names_the_scan_group() {
        let groups = [
            group(b"config\0", 4),
            group(b"scan\0", 5),
            group(b"mlme\0", 7),
        ]
        .concat();
        let body = [
            attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
            attr(CTRL_ATTR_FAMILY_ID, &28u16.to_ne_bytes()),
            attr(CTRL_ATTR_MCAST_GROUPS | 0x8000, &groups),
        ]
        .concat();
        assert_eq!(family(&message(GENL_ID_CTRL, 1, &body)), Some((28, 5)));
        // The kernel's refusal (no nl80211) is an error message, not a family record.
        assert_eq!(family(&message(2, 0, &[])), None);
        assert_eq!(family(&family_request()), None);
    }

    #[test]
    fn only_this_interfaces_scans_count() {
        let on = |ifindex: u32, cmd| {
            let attrs = [
                attr(1, &0u32.to_ne_bytes()),
                attr(NL80211_ATTR_IFINDEX, &ifindex.to_ne_bytes()),
            ];
            message(28, cmd, &attrs.concat())
        };
        let stream = [
            on(3, NL80211_CMD_TRIGGER_SCAN),
            on(9, NL80211_CMD_TRIGGER_SCAN),
            on(3, 37), // a regulatory change
            message(31, NL80211_CMD_TRIGGER_SCAN, &[]),
            on(3, NL80211_CMD_NEW_SCAN_RESULTS),
            on(3, NL80211_CMD_SCAN_ABORTED),
        ]
        .concat();
        assert_eq!(
            events(&stream, 28, 3).collect::<Vec<_>>(),
            [true, false, false]
        );
        // A cut-off read yields what it holds whole.
        assert_eq!(events(&stream[..stream.len() - 5], 28, 3).count(), 2);
    }

    #[test]
    fn a_gap_counts_against_the_scan_it_falls_in() {
        let state = Arc::new(State::new(Instant::now()));
        let watch = ScanWatch(state.clone());
        assert!(!watch.note_gap());
        assert_eq!(watch.stalled(), 0);
        state.note(true, "wlan0");
        assert!(watch.running());
        assert!(watch.note_gap());
        assert!(watch.note_gap());
        assert_eq!(watch.stalled(), 1);
        let fresh = Duration::from_secs(60);
        assert!(!watch.just_over(fresh), "it still runs");
        state.note(false, "wlan0");
        state.note(false, "wlan0");
        assert!(!watch.running());
        assert!(!watch.note_gap());
        assert_eq!(watch.stalled(), 1);
        assert!(watch.just_over(fresh));
        assert!(!watch.just_over(Duration::ZERO), "its results are old");
        // A second scan that stalls nothing leaves the count; one that does moves it.
        state.note(true, "wlan0");
        state.note(false, "wlan0");
        state.note(true, "wlan0");
        watch.note_gap();
        assert_eq!(watch.stalled(), 3);
        // Scans that were stopped count for nothing; one that comes anyway has a higher number.
        watch.stopped();
        assert_eq!(watch.stalled(), 0);
        assert!(!watch.just_over(fresh));
        state.note(true, "wlan0");
        watch.note_gap();
        assert_eq!(watch.stalled(), 4);
    }

    #[test]
    fn a_scan_whose_end_went_unheard_stops_counting() {
        let late = Instant::now() - std::time::Duration::from_millis(SCAN_MAX_MS + 5);
        let state = State::new(late);
        state.began_ms.store(1, Ordering::Relaxed);
        assert!(!ScanWatch(Arc::new(state)).running());
    }
}

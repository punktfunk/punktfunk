//! mDNS browse of `_punktfunk._udp` (TXT `fp`/`pair`/`id`; host crate
//! `discovery.rs`). A worker streams [`DiscoveryEvent`]; it exits when the
//! receiver is dropped, polled so an empty LAN still stops.
//!
//! The fold those events feed and the saved-host match are [`crate::host_list`], portable
//! and re-exported here.

use crate::trust::same_pin;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// DNS-SD type hosts advertise. See host crate `punktfunk_host::hostsys::discovery`.
const SERVICE_TYPE: &str = "_punktfunk._udp.local.";

pub use crate::host_list::{fold, same_host, Adverts, DiscoveryEvent};
pub use punktfunk_core::discovery::DiscoveredHost;

/// Cheap-to-clone flag: force an immediate re-query. A request after the
/// browse ends is never read.
///
/// `mdns-sd` re-queries on a doubling backoff (1s, 2s, 4s … cap 1h), so a
/// long-lived browse is passive. Re-querying resets that clock.
#[derive(Clone, Debug)]
pub struct Rescan(Arc<AtomicBool>);

impl Rescan {
    /// Set the flag; the query follows within a tick. Coalesces: many requests, one query.
    pub fn request(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A browse watched for one host while it wakes. It owns the one advert match rule the
/// wake-and-wait loops share, and their rescan cadence.
pub struct AdvertWatch {
    rx: async_channel::Receiver<DiscoveryEvent>,
    rescan: Rescan,
    polls: u32,
}

impl AdvertWatch {
    pub fn start() -> AdvertWatch {
        let (rx, rescan) = browse();
        AdvertWatch {
            rx,
            rescan,
            polls: 0,
        }
    }

    /// Where the host advertised from since the last poll, if it did. A pinned host
    /// (`fp` non-empty) is matched by its pin alone ([`same_pin`]), so never by an advert
    /// without one; an unpinned host by `addr:port`.
    ///
    /// Every fifth poll re-queries: `mdns-sd`'s backoff has doubled past a minute by the
    /// time a cold box finishes booting.
    pub fn poll(&mut self, fp: Option<&str>, addr: &str, port: u16) -> Option<(String, u16)> {
        let fp = fp.unwrap_or_default();
        let mut seen = None;
        while let Ok(ev) = self.rx.try_recv() {
            let DiscoveryEvent::Resolved(h) = ev else {
                continue;
            };
            let here = fp.is_empty() && h.addr == addr && h.port == port;
            if same_pin(fp, &h.fp_hex).unwrap_or(here) {
                seen = Some((h.addr, h.port));
            }
        }
        self.polls += 1;
        if self.polls % 5 == 0 {
            self.rescan.request();
        }
        seen
    }
}

/// Continuous browse plus [`Rescan`]. A browse that does not start yields a closed receiver.
pub fn browse() -> (async_channel::Receiver<DiscoveryEvent>, Rescan) {
    try_browse().unwrap_or_else(|| (async_channel::unbounded().1, Rescan(Arc::default())))
}

/// [`browse`], or `None` when the daemon, its browse or its worker does not start. The
/// worker exits when the receiver is dropped or the daemon dies — polled on a 250 ms tick,
/// so an empty LAN still stops — and shuts the daemon down on its way out.
pub fn try_browse() -> Option<(async_channel::Receiver<DiscoveryEvent>, Rescan)> {
    let daemon = ServiceDaemon::new()
        .inspect_err(|e| tracing::warn!(error = %e, "mDNS daemon failed — discovery disabled"))
        .ok()?;
    let mut receiver = match daemon.browse(SERVICE_TYPE) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "mDNS browse failed — discovery disabled");
            let _ = daemon.shutdown();
            return None;
        }
    };
    let (tx, rx) = async_channel::unbounded();
    let flag = Arc::new(AtomicBool::new(false));
    let requested = flag.clone();
    let worker = daemon.clone();
    let spawned = std::thread::Builder::new()
        .name("punktfunk-mdns".into())
        .spawn(move || {
            // What the last SearchStarted named: the one line in a bug report that says
            // whether the browse has any interface at all.
            let mut announced = String::new();
            // Poll, do not `recv()`: no adverts is the empty-LAN case and
            // ignored events never touch `tx`. A blocking recv would leak this
            // thread, the daemon, and :5353 on every `discover_for` call.
            loop {
                // Before the `continue` arms that never send (ignored events,
                // no IPv4). Those would otherwise keep the thread with no consumer.
                if tx.is_closed() {
                    break;
                }
                // Same placement: every `continue` below would skip the swap.
                if requested.swap(false, Ordering::Relaxed) {
                    // Re-browse REPLACES the listener: replays the cache, puts a
                    // PTR on the wire now, and resets the `Rescan` backoff.
                    match worker.browse(SERVICE_TYPE) {
                        Ok(r) => receiver = r,
                        Err(e) => tracing::warn!(error = %e, "mDNS rescan failed"),
                    }
                }
                let event = match receiver.recv_timeout(Duration::from_millis(250)) {
                    Ok(event) => event,
                    Err(_) if receiver.is_disconnected() => break,
                    Err(_) => continue,
                };
                let update = match event {
                    ServiceEvent::SearchStarted(what) => {
                        if what != announced {
                            tracing::info!("mDNS browse on {what}");
                            announced = what;
                        }
                        continue;
                    }
                    ServiceEvent::ServiceResolved(info) => {
                        let props = info.get_properties();
                        let v4: Vec<std::net::Ipv4Addr> =
                            info.get_addresses_v4().into_iter().collect();
                        let Some(host) = punktfunk_core::discovery::advert_from_txt(
                            info.get_fullname(),
                            info.get_port(),
                            &v4,
                            |k| props.get_property_val_str(k),
                        ) else {
                            continue;
                        };
                        DiscoveryEvent::Resolved(host)
                    }
                    ServiceEvent::ServiceRemoved(_ty, fullname) => {
                        DiscoveryEvent::Removed { fullname }
                    }
                    _ => continue,
                };
                if tx.send_blocking(update).is_err() {
                    break;
                }
            }
            let _ = worker.shutdown();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "mDNS worker did not start — discovery disabled");
        let _ = daemon.shutdown();
        return None;
    }
    Some((rx, Rescan(flag)))
}

/// Blocking one-shot: browse `timeout`, return deduped-by-`key`, address-sorted.
/// Live UIs want [`browse`]; this is for CLI `discover` and plugin backends.
pub fn discover_for(timeout: Duration) -> Vec<DiscoveredHost> {
    let (rx, _rescan) = browse();
    let deadline = Instant::now() + timeout;
    let mut adverts = Adverts::default();
    while Instant::now() < deadline {
        while let Ok(event) = rx.try_recv() {
            fold(&mut adverts, event);
        }
        // Tick, not blocking recv: `async_channel` has no timeout and this call is bounded.
        std::thread::sleep(Duration::from_millis(50).min(timeout));
    }
    while let Ok(event) = rx.try_recv() {
        fold(&mut adverts, event);
    }
    // Dropping `rx` is what stops the worker (it polls `tx.is_closed()`).
    // Without this, a one-shot leaks a browse per call even on an empty LAN.
    drop(rx);
    sorted(adverts)
}

/// Address then port. IPv4 numeric: lexical sort puts `.10` before `.9`.
fn sorted(adverts: Adverts) -> Vec<DiscoveredHost> {
    let mut hosts: Vec<DiscoveredHost> = adverts.into_values().collect();
    hosts.sort_by_key(|h| {
        (
            h.addr.parse::<std::net::Ipv4Addr>().ok().map(u32::from),
            h.addr.clone(),
            h.port,
        )
    });
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_list::tests::host;

    /// A woken host's advert counts only if it is that host: a pinned target is matched by
    /// its pin wherever it came back, never by an fp-less advert at its old address.
    #[test]
    fn a_pinned_wake_target_is_matched_by_its_pin_alone() {
        let (tx, rx) = async_channel::unbounded();
        let mut w = AdvertWatch {
            rx,
            rescan: Rescan(Arc::default()),
            polls: 0,
        };
        let mut fp_less = host("id-1", "desk._punktfunk._udp.local.", "192.168.1.9");
        fp_less.fp_hex = String::new();
        let mut moved = host("id-2", "desk._punktfunk._udp.local.", "192.168.1.20");
        moved.fp_hex = "bb".into();

        tx.try_send(DiscoveryEvent::Resolved(fp_less.clone()))
            .unwrap();
        assert_eq!(w.poll(Some("bb"), "192.168.1.9", 9777), None);
        // Hex case is not part of the pin.
        tx.try_send(DiscoveryEvent::Resolved(moved)).unwrap();
        assert_eq!(
            w.poll(Some("BB"), "192.168.1.9", 9777),
            Some(("192.168.1.20".into(), 9777))
        );
        // A card saved without a pin has only its address to go on.
        tx.try_send(DiscoveryEvent::Resolved(fp_less)).unwrap();
        assert_eq!(
            w.poll(Some(""), "192.168.1.9", 9777),
            Some(("192.168.1.9".into(), 9777))
        );
        assert!(!w.rescan.0.load(Ordering::Relaxed));
        (0..2).for_each(|_| drop(w.poll(None, "192.168.1.9", 9777)));
        assert!(
            w.rescan.0.load(Ordering::Relaxed),
            "the fifth poll re-queries"
        );
    }

    #[test]
    fn addresses_sort_numerically() {
        let mut adverts = Adverts::default();
        for (i, addr) in ["192.168.1.20", "192.168.1.9", "192.168.1.100"]
            .into_iter()
            .enumerate()
        {
            fold(
                &mut adverts,
                DiscoveryEvent::Resolved(host(&format!("id-{i}"), &format!("h{i}."), addr)),
            );
        }
        let out = sorted(adverts);
        let addrs: Vec<&str> = out.iter().map(|h| h.addr.as_str()).collect();
        assert_eq!(addrs, ["192.168.1.9", "192.168.1.20", "192.168.1.100"]);
    }
}

//! mDNS browse of `_punktfunk._udp` (TXT `fp`/`pair`/`id`; host crate
//! `discovery.rs`). A worker streams [`DiscoveryEvent`]; it exits when the
//! receiver is dropped, which wakes it, so an empty LAN still stops.
//!
//! The fold those events feed and the saved-host match are [`crate::host_list`], portable
//! and re-exported here.

use crate::trust::same_pin;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// DNS-SD type hosts advertise. See host crate `punktfunk_host::hostsys::discovery`.
const SERVICE_TYPE: &str = "_punktfunk._udp.local.";

pub use crate::host_list::{fold, same_host, Adverts, DiscoveryEvent};
pub use punktfunk_core::discovery::DiscoveredHost;

/// Cheap-to-clone handle: force an immediate re-query. A request after the
/// browse ends is never read.
///
/// `mdns-sd` re-queries on a doubling backoff (1s, 2s, 4s … cap 1h), so a
/// long-lived browse is passive. Re-querying resets that clock.
#[derive(Clone, Debug)]
pub struct Rescan(async_channel::Sender<()>);

impl Rescan {
    /// Wake the worker to query now. Coalesces: requests made before it wakes are one query.
    pub fn request(&self) {
        let _ = self.0.try_send(());
    }

    /// A handle and the worker's end of it.
    fn pair() -> (Rescan, async_channel::Receiver<()>) {
        let (tx, rx) = async_channel::bounded(1);
        (Rescan(tx), rx)
    }
}

/// What ended a wait of the mDNS worker.
enum Woke<T> {
    Event(T),
    Rescan,
    /// The consumer dropped its receiver.
    Gone,
}

/// Wait on this thread for `event`, a rescan request or the consumer leaving, whichever comes
/// first. `asking` turns false once every [`Rescan`] is gone, and is not waited on after.
fn next<T>(
    event: impl Future<Output = T>,
    asked: &async_channel::Receiver<()>,
    asking: &mut bool,
    tx: &async_channel::Sender<DiscoveryEvent>,
) -> Woke<T> {
    let mut event = std::pin::pin!(event);
    let mut rescan = std::pin::pin!(asked.recv());
    let mut gone = std::pin::pin!(tx.closed());
    block_on(std::future::poll_fn(|cx| {
        if gone.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Woke::Gone);
        }
        if *asking {
            match rescan.as_mut().poll(cx) {
                Poll::Ready(Ok(())) => return Poll::Ready(Woke::Rescan),
                Poll::Ready(Err(_)) => *asking = false,
                Poll::Pending => {}
            }
        }
        event.as_mut().poll(cx).map(Woke::Event)
    }))
}

/// Run `fut` to its end on this thread, parked between polls.
fn block_on<T>(fut: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut cx = Context::from_waker(&waker);
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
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
    browse_with(|| {})
}

/// [`browse`] that calls `wake` after each event it sends, for a consumer that sleeps
/// between events instead of polling the receiver.
pub fn browse_with(
    wake: impl Fn() + Send + 'static,
) -> (async_channel::Receiver<DiscoveryEvent>, Rescan) {
    try_browse_with(wake).unwrap_or_else(|| (async_channel::unbounded().1, Rescan::pair().0))
}

/// [`browse`], or `None` when the daemon, its browse or its worker does not start.
pub fn try_browse() -> Option<(async_channel::Receiver<DiscoveryEvent>, Rescan)> {
    try_browse_with(|| {})
}

/// [`try_browse`], calling `wake` after each event it sends. The worker sleeps until an
/// advert, a [`Rescan`] or the receiver's drop wakes it, so an empty LAN still stops. It exits
/// when the receiver is dropped or the daemon dies, and shuts the daemon down on its way out.
fn try_browse_with(
    wake: impl Fn() + Send + 'static,
) -> Option<(async_channel::Receiver<DiscoveryEvent>, Rescan)> {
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
    let (rescan, asked) = Rescan::pair();
    let worker = daemon.clone();
    let spawned = std::thread::Builder::new()
        .name("punktfunk-mdns".into())
        .spawn(move || {
            // What the last SearchStarted named: the one line in a bug report that says
            // whether the browse has any interface at all.
            let mut announced = String::new();
            let mut asking = true;
            // The consumer's drop wakes the wait: no adverts is the empty-LAN case,
            // and a wait for an advert alone would leak this thread, the daemon,
            // and :5353 on every `discover_for` call.
            loop {
                let event = match next(receiver.recv_async(), &asked, &mut asking, &tx) {
                    Woke::Gone => break,
                    Woke::Rescan => {
                        // Re-browse REPLACES the listener: replays the cache, puts a
                        // PTR on the wire now, and resets the `Rescan` backoff.
                        match worker.browse(SERVICE_TYPE) {
                            Ok(r) => receiver = r,
                            Err(e) => tracing::warn!(error = %e, "mDNS rescan failed"),
                        }
                        continue;
                    }
                    Woke::Event(Ok(event)) => event,
                    Woke::Event(Err(_)) => break,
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
                wake();
            }
            let _ = worker.shutdown();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "mDNS worker did not start — discovery disabled");
        let _ = daemon.shutdown();
        return None;
    }
    Some((rx, rescan))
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
        let (rescan, asked) = Rescan::pair();
        let mut w = AdvertWatch {
            rx,
            rescan,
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
        assert!(asked.try_recv().is_err());
        (0..2).for_each(|_| drop(w.poll(None, "192.168.1.9", 9777)));
        assert!(asked.try_recv().is_ok(), "the fifth poll re-queries");
    }

    /// The worker's wait ends on an advert, a rescan or the consumer leaving, and stops
    /// waiting on rescans once no handle is left.
    #[test]
    fn the_worker_wakes_for_each_thing_it_waits_on() {
        let (tx, rx) = async_channel::unbounded::<DiscoveryEvent>();
        let (rescan, asked) = Rescan::pair();
        let (adverts, advert) = async_channel::unbounded::<u8>();
        let mut asking = true;
        let poster = std::thread::spawn(move || adverts.send_blocking(7));
        let woke = next(advert.recv(), &asked, &mut asking, &tx);
        assert!(matches!(woke, Woke::Event(Ok(7))));
        poster.join().unwrap().unwrap();
        let asker = std::thread::spawn(move || {
            rescan.request();
            rescan.request();
        });
        asker.join().unwrap();
        let woke = next(std::future::pending::<()>(), &asked, &mut asking, &tx);
        assert!(matches!(woke, Woke::Rescan), "two requests, one query");
        let woke = next(std::future::ready(()), &asked, &mut asking, &tx);
        assert!(matches!(woke, Woke::Event(())));
        assert!(!asking, "the last handle went with the asker");
        let leaver = std::thread::spawn(move || drop(rx));
        let woke = next(std::future::pending::<()>(), &asked, &mut asking, &tx);
        assert!(matches!(woke, Woke::Gone));
        leaver.join().unwrap();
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

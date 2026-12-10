//! mDNS browse of `_punktfunk._udp` (TXT `fp`/`pair`/`id`; host crate
//! `discovery.rs`). A worker streams [`DiscoveryEvent`]; it exits when the
//! receiver is dropped, which wakes it, so an empty LAN still stops. The queue keeps the newest
//! [`QUEUE`] events. When events are lost, the worker starts the browse over behind a
//! [`DiscoveryEvent::Reset`].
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

/// Events the consumer's queue holds. A full queue drops its oldest, since the newest is the
/// current state. A restart's replay reaches the consumer as at most 257 events (a reset and one
/// advert per cached PTR), so a replay alone is never a loss.
const QUEUE: usize = 1024;

/// Least time between two starts of a browse that lost events. Each start puts a PTR query on
/// the wire and replays the cache to the consumer.
const RESTART_GAP: Duration = Duration::from_secs(1);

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

/// The worker's end of the consumer's queue.
struct Feed {
    tx: async_channel::Sender<DiscoveryEvent>,
    /// Events sent since the last [`DiscoveryEvent::Reset`], that one included.
    since_reset: usize,
}

/// What became of an event sent to the consumer.
#[derive(Debug, PartialEq)]
enum Forward {
    Sent,
    /// The queue dropped an event the consumer still needed: its view is wrong until the next
    /// [`DiscoveryEvent::Reset`].
    Lost,
    /// The consumer is gone.
    Closed,
}

impl Feed {
    fn new(tx: async_channel::Sender<DiscoveryEvent>) -> Feed {
        Feed { tx, since_reset: 0 }
    }

    /// Queue `event`, dropping the oldest when full. The queue holds the newest `capacity`
    /// events, so the one dropped comes at or after the last `Reset` only when more than
    /// `capacity` went out since. An older one is void anyway.
    fn forward(&mut self, event: DiscoveryEvent) -> Forward {
        if matches!(event, DiscoveryEvent::Reset) {
            self.since_reset = 0;
        }
        self.since_reset += 1;
        let capacity = self.tx.capacity().unwrap_or(usize::MAX);
        match self.tx.force_send(event) {
            Ok(Some(_)) if self.since_reset > capacity => Forward::Lost,
            Ok(_) => Forward::Sent,
            Err(_) => Forward::Closed,
        }
    }
}

/// What a start of the browse came to.
#[derive(Debug, PartialEq)]
enum Restart {
    /// A new browse runs, and the consumer was told to drop every advert first.
    Done,
    /// The daemon's command queue was full. Try again after [`RESTART_GAP`].
    Retry,
    /// The daemon or the consumer is gone.
    Stop,
}

/// Start the browse over: `browse` replaces `rx`, and [`DiscoveryEvent::Reset`] goes out ahead
/// of the new browse's replay of the cache.
fn restart<R>(browse: impl FnOnce() -> mdns_sd::Result<R>, rx: &mut R, feed: &mut Feed) -> Restart {
    if feed.tx.is_closed() {
        return Restart::Stop;
    }
    match browse() {
        Ok(new) => {
            *rx = new;
            match feed.forward(DiscoveryEvent::Reset) {
                Forward::Closed => Restart::Stop,
                Forward::Sent | Forward::Lost => Restart::Done,
            }
        }
        Err(mdns_sd::Error::DaemonShutdown) => Restart::Stop,
        Err(_) => Restart::Retry,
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
///
/// The consumer's queue drops its oldest event when full, and mdns-sd ends a subscription
/// whose own queue fills. Either loss starts the browse over behind a
/// [`DiscoveryEvent::Reset`], at most once per [`RESTART_GAP`].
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
    let (tx, rx) = async_channel::bounded(QUEUE);
    let (rescan, asked) = Rescan::pair();
    let worker = daemon.clone();
    let spawned = std::thread::Builder::new()
        .name("punktfunk-mdns".into())
        .spawn(move || {
            // What the last SearchStarted named: the one line in a bug report that says
            // whether the browse has any interface at all.
            let mut announced = String::new();
            let mut asking = true;
            let mut feed = Feed::new(tx);
            let mut stale = false;
            let mut last_start: Option<Instant> = None;
            // The consumer's drop wakes the wait: no adverts is the empty-LAN case,
            // and a wait for an advert alone would leak this thread, the daemon,
            // and :5353 on every `discover_for` call.
            loop {
                if stale {
                    // A closed subscription would wake the wait at once: the gap keeps this
                    // loop from spinning.
                    if let Some(at) = last_start {
                        std::thread::sleep(RESTART_GAP.saturating_sub(at.elapsed()));
                    }
                    last_start = Some(Instant::now());
                    match restart(|| worker.browse(SERVICE_TYPE), &mut receiver, &mut feed) {
                        Restart::Done => {
                            stale = false;
                            tracing::info!("mDNS browse restarted");
                            wake();
                        }
                        Restart::Retry => continue,
                        Restart::Stop => break,
                    }
                }
                let event = match next(receiver.recv_async(), &asked, &mut asking, &feed.tx) {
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
                    // mdns-sd ended the subscription: its queue filled, or the daemon is gone.
                    Woke::Event(Err(_)) => {
                        stale = true;
                        continue;
                    }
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
                match feed.forward(update) {
                    Forward::Sent => {}
                    Forward::Lost => stale = true,
                    Forward::Closed => break,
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

    fn removed(n: u8) -> DiscoveryEvent {
        DiscoveryEvent::Removed {
            fullname: n.to_string(),
        }
    }

    /// A full queue drops its oldest event and keeps the newest.
    #[test]
    fn a_full_queue_keeps_the_newest() {
        let (tx, rx) = async_channel::bounded(2);
        let mut feed = Feed::new(tx);
        assert_eq!(feed.forward(removed(1)), Forward::Sent);
        assert_eq!(feed.forward(removed(2)), Forward::Sent);
        assert_eq!(feed.forward(removed(3)), Forward::Lost);
        let left: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|e| match e {
                DiscoveryEvent::Removed { fullname } => Some(fullname),
                _ => None,
            })
            .collect();
        assert_eq!(left, ["2", "3"]);
        drop(rx);
        assert_eq!(feed.forward(removed(4)), Forward::Closed);
    }

    /// A replay queued behind an undrained one drops only events its reset voids, so it is no
    /// loss. More events than the queue holds after one reset are.
    #[test]
    fn a_replay_behind_a_replay_loses_nothing() {
        let (tx, _rx) = async_channel::bounded(4);
        let mut feed = Feed::new(tx);
        for _ in 0..2 {
            assert_eq!(feed.forward(DiscoveryEvent::Reset), Forward::Sent);
            for n in 0..3 {
                assert_eq!(feed.forward(removed(n)), Forward::Sent);
            }
        }
        assert_eq!(feed.forward(removed(3)), Forward::Lost);
    }

    /// A restart sends a reset ahead of the new browse, retries a full daemon queue, and stops
    /// for a dead daemon or a gone consumer.
    #[test]
    fn a_restart_voids_the_adverts() {
        let (tx, rx) = async_channel::bounded(QUEUE);
        let mut feed = Feed::new(tx);
        let mut browse = 0;
        assert_eq!(restart(|| Ok(1), &mut browse, &mut feed), Restart::Done);
        assert_eq!(browse, 1);
        assert!(matches!(rx.try_recv(), Ok(DiscoveryEvent::Reset)));
        let again = restart(|| Err(mdns_sd::Error::Again), &mut browse, &mut feed);
        assert_eq!(again, Restart::Retry);
        let shutdown = || Err(mdns_sd::Error::DaemonShutdown);
        assert_eq!(restart(shutdown, &mut browse, &mut feed), Restart::Stop);
        assert_eq!(browse, 1);
        drop(rx);
        assert_eq!(restart(|| Ok(2), &mut browse, &mut feed), Restart::Stop);
    }

    /// The flood proof, run by hand next to a flooder (`--ignored --nocapture`). Prints a
    /// line at the start, then one per poll for 300 s: seconds, rows, events by kind, VmRSS and
    /// the first names. Polls every 5 s, as a slow front end does, so a flood overfills the
    /// queue. Ends on `late` alone, at its second address, after `check4` and `check6` were
    /// seen, with VmRSS under 256 MiB throughout.
    #[test]
    #[ignore = "needs a flooder on the same network"]
    fn browse_outlives_a_flood() {
        fn rss_kb() -> u64 {
            #[cfg(target_os = "linux")]
            if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
                let line = status.lines().find(|l| l.starts_with("VmRSS:"));
                let kb = line.unwrap_or_default().split_whitespace().nth(1);
                return kb.and_then(|kb| kb.parse().ok()).unwrap_or_default();
            }
            0
        }
        let (rx, _rescan) = browse();
        let start = Instant::now();
        let mut adverts = Adverts::default();
        let mut seen = std::collections::BTreeSet::new();
        // Resolved, removed, anything else (a reset).
        let mut kinds = [0u64; 3];
        let mut peak = 0;
        println!("browse started");
        while start.elapsed() < Duration::from_secs(300) {
            while let Ok(event) = rx.try_recv() {
                match &event {
                    DiscoveryEvent::Resolved(h) => {
                        kinds[0] += 1;
                        if h.name.starts_with("check") {
                            seen.insert(h.name.clone());
                        }
                    }
                    DiscoveryEvent::Removed { .. } => kinds[1] += 1,
                    #[allow(unreachable_patterns)]
                    _ => kinds[2] += 1,
                }
                fold(&mut adverts, event);
            }
            let names: Vec<&str> = adverts.values().take(3).map(|h| h.name.as_str()).collect();
            let (t, rows) = (start.elapsed().as_secs(), adverts.values().count());
            let rss = rss_kb();
            peak = peak.max(rss);
            println!("{t} rows={rows} events={kinds:?} rss_kb={rss} {names:?}");
            std::thread::sleep(Duration::from_secs(5));
        }
        assert!(peak < 256 * 1024, "peak VmRSS {peak} kB");
        let rows: Vec<(String, String)> = adverts
            .values()
            .map(|h| (h.name.clone(), h.addr.clone()))
            .collect();
        assert_eq!(rows, [("late".to_string(), "10.99.0.2".to_string())]);
        let checked = seen.contains("check4") && seen.contains("check6");
        assert!(checked, "{seen:?}");
    }
}

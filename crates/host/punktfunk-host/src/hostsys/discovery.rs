//! Native punktfunk mDNS advert; [`crate::gamestream::mdns`] is the GameStream analogue.
//!
//! Type **`_punktfunk._udp.local.`** (UDP: the protocol is QUIC). Port is the QUIC
//! control/data port a client `--connect`s. TXT:
//!
//! - `proto` — service id ([`NATIVE_PROTO`], `punktfunk/2`). The desktop and Android clients
//!   drop an advert with another value, and 0.43 ones accept only `punktfunk/1`; the Apple
//!   client does not read it. `wire` names the protocols answered.
//! - `fp` — host cert SHA-256 (lowercase hex). mDNS is unauthenticated, so this is advisory;
//!   TOFU still verifies on connect. It stays the host's name after a client's pin moves.
//! - `pq` — the ML-DSA-87 cert's SHA-256: the pin a client holds once it rolled over.
//! - `pair` — `required` or `optional`.
//! - `id` — stable uniqueid (dedup across IPs / re-advertises).
//! - `mgmt` — management API TCP port when served; omitted otherwise.
//! - `mac` — wake-capable NIC MAC(s), comma-separated, routed NIC first; omitted when none.
//! - `os` — OS identity chain (`linux/fedora/bazzite`; [`crate::osinfo`]).
//! - `vr` — `2` on a host that offers VR: SteamVR is installed, the driver is there and
//!   `PUNKTFUNK_VR` is not off; on a door while any running seat's host offers VR. Else omitted.
//! - `wire` — the punktfunk protocols this host answers, comma-separated (`2`).
//! - `addr` — IPv4 this advert was registered for. The resolved A-set is a union polluted by
//!   other per-interface responders; the picker uses this as a tie-break.
//!
//! Every TXT value is advisory. Pinning and pairing still happen on connect.

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::cell::Cell;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

pub const NATIVE_SERVICE: &str = "_punktfunk._udp.local.";

/// The `PUNKTFUNK_MDNS` row. Default ON; off disables both native and GameStream adverts.
/// CLI `--no-mdns` is the same knob. Multicast-dead environments (bridged Docker, CI netns)
/// otherwise abort the GameStream plane; clients can still dial a manually-added host.
pub(crate) fn mdns_enabled() -> bool {
    pf_host_config::row_bool("PUNKTFUNK_MDNS")
}

pub const NATIVE_PROTO: &str = "punktfunk/2";

/// A-record target (`<label>.local.`), not the service instance name. Instance may be free
/// text (`PUNKTFUNK_HOST_NAME`); a host name may not. `mdns-sd` rejects the whole `ServiceInfo`
/// if the target is illegal, which takes discovery down rather than looking wrong. Already-legal
/// names pass through; anything outside `[A-Za-z0-9.-]` becomes `-`. A non-ASCII name also gets
/// `-` and 6 hex of its SHA-256, so two all-CJK hosts on one LAN do not answer for one label.
pub(crate) fn dns_label(name: &str) -> String {
    let name = name.trim();
    let mut out = String::new();
    for c in name.chars() {
        if out.len() >= 63 {
            break;
        }
        out.push(if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
            c
        } else {
            '-'
        });
    }
    let out = match out.trim_matches(['-', '.']) {
        "" => "punktfunk-host",
        out => out,
    };
    if name.is_ascii() {
        return out.to_string();
    }
    use sha2::Digest as _;
    let tag = hex::encode(&sha2::Sha256::digest(name.as_bytes())[..3]);
    let base = out[..out.len().min(63 - 7)].trim_end_matches(['-', '.']);
    format!("{base}-{tag}")
}

/// Holds the mDNS daemon; dropping it unregisters the service and stops the re-announce loop.
pub struct Advert {
    _daemon: ServiceDaemon,
    /// Never sent on. Drop disconnects the re-announce thread's recv and ends it immediately,
    /// instead of leaving a loop polling for a service nobody advertises.
    _stop: mpsc::Sender<()>,
}

const IP_RECHECK: Duration = Duration::from_secs(10);

/// What the last multicast probe found. The `local_network` check reads it.
#[cfg(target_os = "macos")]
static LOCAL_NETWORK_REFUSED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
pub(crate) fn local_network_refused() -> bool {
    LOCAL_NETWORK_REFUSED.load(Ordering::Relaxed)
}

/// Whether macOS lets this process send multicast on the LAN. An app without the Local Network
/// permission gets `EHOSTUNREACH` for every such send. The probe packet has a TTL of 0 and no
/// loopback, so no machine receives it. `None` without a LAN address or on any other error.
#[cfg(target_os = "macos")]
fn lan_multicast_allowed() -> Option<bool> {
    let IpAddr::V4(ip) = crate::identity::primary_local_ip()? else {
        return None;
    };
    let sock = std::net::UdpSocket::bind((ip, 0)).ok()?;
    sock.set_multicast_ttl_v4(0).ok()?;
    sock.set_multicast_loop_v4(false).ok()?;
    socket2::SockRef::from(&sock)
        .set_multicast_if_v4(&ip)
        .ok()?;
    // An empty DNS header.
    match sock.send_to(&[0; 12], (Ipv4Addr::new(224, 0, 0, 251), 5353)) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::HostUnreachable => Some(false),
        Err(e) => {
            tracing::debug!(error = %e, "multicast probe did not send");
            None
        }
    }
}

/// Probes the Local Network permission and pushes its check when the answer changed.
#[cfg(target_os = "macos")]
fn note_local_network() {
    let Some(allowed) = lan_multicast_allowed() else {
        return;
    };
    let refused = !allowed;
    if LOCAL_NETWORK_REFUSED.swap(refused, Ordering::Relaxed) != refused {
        crate::diagnostics::catalog::push_local_network();
    }
}

/// The addresses an advert carries: the routed one first (loopback while the machine has none),
/// then this machine's address on a Steam Frame adapter network, which no default route names.
/// mdns-sd sends each address only on the interface that holds it.
pub(crate) fn current_addrs() -> Vec<IpAddr> {
    let routed = crate::identity::primary_local_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let mut addrs = vec![routed];
    for ip in punktfunk_core::discovery::frame_adapter_ips() {
        if IpAddr::V4(ip) != routed {
            addrs.push(IpAddr::V4(ip));
        }
    }
    addrs
}

/// Register `build(facts)` for what `facts` reads now, the [`current_addrs`] among it, and again
/// whenever that changes. Shared by [`advertise_native`] and [`crate::gamestream::mdns`].
///
/// mDNS records are pushed: the facts true at `register()` keep being announced until a
/// newer set is registered. A second `register()` of the same fullname is an update.
///
/// Poll the addresses; do not subscribe to the daemon's `IpAdd` events. The NIC often already
/// has an address and only the default route lands late, so no interface event fires.
pub(crate) fn advertise_live<F: PartialEq + std::fmt::Debug + Send + 'static>(
    service: &'static str,
    facts: impl Fn() -> F + Send + 'static,
    build: impl Fn(&F) -> Result<ServiceInfo> + Send + 'static,
) -> Result<Advert> {
    let daemon = ServiceDaemon::new().context("create mDNS daemon")?;
    let registered = facts();
    daemon
        .register(build(&registered)?)
        .with_context(|| format!("register {service} mDNS service"))?;

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let bg_daemon = daemon.clone();
    std::thread::spawn(move || {
        let mut announced = registered;
        // Sleep and stop signal: timeout → re-check; `Disconnected` when `Advert` drops.
        while matches!(
            stop_rx.recv_timeout(IP_RECHECK),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            #[cfg(target_os = "macos")]
            note_local_network();
            let now = facts();
            if now == announced {
                continue;
            }
            match build(&now)
                .and_then(|info| bg_daemon.register(info).context("re-register mDNS service"))
            {
                Ok(()) => {
                    tracing::info!(service, from = ?announced, to = ?now, "mDNS advert changed — re-announced");
                    announced = now;
                }
                // Keep the previous record and retry next tick rather than going dark.
                Err(e) => {
                    tracing::warn!(service, error = %format!("{e:#}"), "mDNS re-announce failed");
                }
            }
        }
    });
    Ok(Advert {
        _daemon: daemon,
        _stop: stop_tx,
    })
}

/// Native LAN advert. One argument per TXT key; a params struct would restate the module doc.
/// `vr=2` is there only while `vr` says that the host offers VR.
#[allow(clippy::too_many_arguments)]
pub fn advertise_native(
    hostname: &str,
    port: u16,
    fingerprint: &str,
    pq_fingerprint: &str,
    require_pairing: bool,
    uniqueid: &str,
    mgmt_port: Option<u16>,
    os_chain: &str,
    vr: Arc<AtomicBool>,
) -> Result<Advert> {
    // `hostname` is the instance label clients read back; the A-record target must be a legal
    // DNS name, hence [`dns_label`].
    let host_name = format!("{}.local.", dns_label(hostname));
    // Owned: [`advertise_live`] rebuilds the record on a change. Everything except the address
    // (and MACs derived from it) and `vr` is fixed, so it is computed once and moved in.
    let instance = hostname.to_string();
    let mut fixed: HashMap<String, String> = HashMap::new();
    fixed.insert("proto".into(), NATIVE_PROTO.into());
    fixed.insert("fp".into(), fingerprint.to_string());
    fixed.insert("pq".into(), pq_fingerprint.to_string());
    fixed.insert(
        "pair".into(),
        if require_pairing {
            "required"
        } else {
            "optional"
        }
        .into(),
    );
    fixed.insert("id".into(), uniqueid.to_string());
    fixed.insert("wire".into(), "2".into());
    if let Some(mgmt) = mgmt_port {
        fixed.insert("mgmt".into(), mgmt.to_string());
    }
    if !os_chain.is_empty() {
        fixed.insert("os".into(), os_chain.to_string());
    }
    tracing::info!(
        service = "_punktfunk._udp",
        port,
        host = %host_name,
        pair = if require_pairing { "required" } else { "optional" },
        "native punktfunk mDNS advertising"
    );
    let checked = Cell::new(None);
    let facts = move || native_facts(&vr);
    advertise_live(NATIVE_SERVICE, facts, move |facts| {
        // Detect and warn only, again when the routed address changed: its NIC may be another.
        let ip = facts.0[0];
        if checked.replace(Some(ip)) != Some(ip) {
            crate::wol::warn_if_not_armed(ip);
        }
        native_record(&fixed, &instance, &host_name, port, facts)
    })
}

/// What of the native record changes while the host runs: the [`current_addrs`], and whether the
/// host offers VR.
fn native_facts(vr: &AtomicBool) -> (Vec<IpAddr>, bool) {
    (current_addrs(), vr.load(Ordering::Relaxed))
}

/// The native record: the `fixed` TXT keys and those that follow [`native_facts`].
fn native_record(
    fixed: &HashMap<String, String>,
    instance: &str,
    host_name: &str,
    port: u16,
    (addrs, vr): &(Vec<IpAddr>, bool),
) -> Result<ServiceInfo> {
    let ip = addrs[0];
    let mut props = fixed.clone();
    if *vr {
        props.insert("vr".into(), "2".into());
    }
    // Re-read on each rebuild: the routed NIC (and its MAC) may have changed.
    let macs = crate::wol::wake_macs(ip);
    if !macs.is_empty() {
        props.insert("mac".into(), macs.join(","));
    }
    props.insert("addr".into(), ip.to_string());
    ServiceInfo::new(NATIVE_SERVICE, instance, host_name, &addrs[..], port, props)
        .context("build native mDNS ServiceInfo")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The advert has `vr=2` while the host offers VR and no `vr` otherwise. A changed offer alone
    /// is a changed advert, which is announced again.
    #[test]
    fn the_native_advert_follows_the_vr_offer() {
        let vr = AtomicBool::new(false);
        let said = |facts: &(Vec<IpAddr>, bool)| {
            let record = native_record(&HashMap::new(), "box", "box.local.", 9777, facts);
            let record = record.expect("a record");
            record.get_property_val_str("vr").map(str::to_owned)
        };
        let before = native_facts(&vr);
        assert_eq!(said(&before), None);
        vr.store(true, Ordering::Relaxed);
        let after = (before.0.clone(), native_facts(&vr).1);
        assert_eq!(said(&after).as_deref(), Some("2"));
        assert_ne!(before, after);
    }

    #[test]
    fn dns_label_passes_machine_names_through_and_tames_display_names() {
        // Machine hostnames (no `PUNKTFUNK_HOST_NAME`) pass through unchanged.
        for plain in ["bazzite-htpc", "DESKTOP-1A2B3C", "box.lan", "steamdeck"] {
            assert_eq!(dns_label(plain), plain);
        }
        // Free-text display names become a legal label instead of poisoning the record.
        assert_eq!(dns_label("Living Room PC"), "Living-Room-PC");
        assert_eq!(dns_label("  Ben's Rig!  "), "Ben-s-Rig");
        assert_eq!(dns_label("***"), "punktfunk-host");
        assert_eq!(dns_label(""), "punktfunk-host");
        // DNS caps a label at 63 bytes.
        assert_eq!(dns_label(&"a".repeat(200)), "a".repeat(63));
    }

    /// A non-ASCII name keeps a label of its own: two all-CJK hosts would otherwise both answer
    /// for `punktfunk-host.local.`. The suffix is the name's SHA-256, so it never moves.
    #[test]
    fn dns_label_tells_non_ascii_names_apart() {
        assert_eq!(dns_label("客厅电脑"), "punktfunk-host-dce017");
        assert_eq!(dns_label("書斎"), "punktfunk-host-c4cdbc");
        assert_eq!(dns_label(" 거실 PC "), "PC-673531");
        assert_eq!(dns_label("Wohnzimmer-PC ☕"), "Wohnzimmer-PC-055666");
        let long = dns_label(&format!("{}漢", "a".repeat(200)));
        assert_eq!(long.len(), 63);
        assert!(long.starts_with(&"a".repeat(56)), "{long}");
    }

    /// An advert is registered again when a fact it carries changes, and only then. Its loopback
    /// address is one that no interface but the loopback sends.
    #[test]
    fn an_advert_is_registered_again_on_a_change_alone() {
        use super::*;
        let vr = Arc::new(AtomicBool::new(false));
        let (built, builds) = mpsc::channel();
        let flag = vr.clone();
        let facts = move || (Ipv4Addr::LOCALHOST, flag.load(Ordering::Relaxed));
        let _advert = advertise_live("_pf-test._udp.local.", facts, move |(ip, vr)| {
            built.send(*vr).unwrap();
            let addr = IpAddr::V4(*ip);
            ServiceInfo::new("_pf-test._udp.local.", "a", "a.local.", addr, 1, None)
                .context("build")
        })
        .unwrap();
        assert_eq!(builds.try_recv(), Ok(false));
        vr.store(true, Ordering::Relaxed);
        let next = || builds.recv_timeout(IP_RECHECK + Duration::from_secs(5));
        assert_eq!(next(), Ok(true));
        assert_eq!(next(), Err(mpsc::RecvTimeoutError::Timeout));
    }
}

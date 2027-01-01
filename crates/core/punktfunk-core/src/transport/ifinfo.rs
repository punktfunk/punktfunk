//! What the OS says about the interface behind a socket: its kind, link speed and MTU. Linux
//! reads `/sys/class/net`, Apple an `ioctl`, Windows the adapter list; any other platform says
//! "the OS did not say". A fact nobody could sample is `0`, never a guess.

// Crate-wide deny(unsafe_code) carve-out (lib.rs): `ioctl`s into records these functions own
// and the address-list walk (Apple), the adapter-list walk (Windows); nothing here interprets
// network bytes.
#![allow(unsafe_code)]

pub use super::LinkFacts;
use std::net::IpAddr;

/// The interface holding `ip`, by name; `None` when no interface has it.
#[cfg(target_os = "horizon")]
pub fn iface_for(_ip: IpAddr) -> Option<String> {
    None
}

/// The interface holding `ip`, by name; `None` when no interface has it. One `getifaddrs`
/// walk: `if_addrs` asks each entry's index, and Apple's `if_nametoindex` lists every
/// interface again for each.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub fn iface_for(ip: IpAddr) -> Option<String> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid out-pointer; a list written on success is freed below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return None;
    }
    let mut found = None;
    let mut at = head;
    while !at.is_null() && found.is_none() {
        // SAFETY: `at` is a node of the list `getifaddrs` wrote, which lives until the
        // `freeifaddrs` below. Its `ifa_addr` is null or a sockaddr as long as its family
        // says, and `ifa_name` a NUL-terminated name.
        unsafe {
            let ifa = &*at;
            let sa = ifa.ifa_addr;
            let addr = match sa.as_ref().map(|s| i32::from(s.sa_family)) {
                Some(libc::AF_INET) => {
                    let v4 = sa.cast::<libc::sockaddr_in>().read_unaligned();
                    Some(IpAddr::from(v4.sin_addr.s_addr.to_ne_bytes()))
                }
                Some(libc::AF_INET6) => {
                    let v6 = sa.cast::<libc::sockaddr_in6>().read_unaligned();
                    Some(IpAddr::from(v6.sin6_addr.s6_addr))
                }
                _ => None,
            };
            if addr == Some(ip) {
                found = Some(
                    std::ffi::CStr::from_ptr(ifa.ifa_name)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            at = ifa.ifa_next;
        }
    }
    // SAFETY: `head` is the list the successful `getifaddrs` above wrote, freed once.
    unsafe { libc::freeifaddrs(head) };
    found
}

/// The interface holding `ip`, by name; `None` when no interface has it.
#[cfg(not(any(
    target_os = "horizon",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos"
)))]
pub fn iface_for(ip: IpAddr) -> Option<String> {
    if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .find(|i| i.ip() == ip)
        .map(|i| i.name)
}

/// Facts of the interface holding `ip`. Windows finds the adapter by address itself; the
/// others go by the interface's name.
pub fn link_facts(ip: IpAddr) -> LinkFacts {
    #[cfg(windows)]
    {
        windows::link_facts_by_ip(ip)
    }
    #[cfg(not(windows))]
    {
        iface_for(ip).map_or(LinkFacts::default(), |name| link_facts_of(&name))
    }
}

/// Facts of the interface this device reaches `toward` through, or its default route's when
/// `None`: the IPv4 one, else the IPv6 one of a device with no IPv4 route. The lookups target
/// documentation addresses (RFC 5737 192.0.2.1, RFC 3849 2001:db8::1), which no LAN holds.
pub fn local_link_facts(toward: Option<IpAddr>) -> LinkFacts {
    let ip = match toward {
        Some(to) => local_ip_toward(to),
        None => local_ip_toward(std::net::Ipv4Addr::new(192, 0, 2, 1).into()).or_else(|| {
            local_ip_toward(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into())
        }),
    };
    ip.map_or(LinkFacts::default(), link_facts)
}

/// The interface this device reaches `peer` through, by name; `None` when the OS did not say.
pub fn iface_toward(peer: IpAddr) -> Option<String> {
    local_ip_toward(peer).and_then(iface_for)
}

/// MTU of the interface this device reaches `peer` through; `0` when the OS did not say.
pub fn mtu_toward(peer: IpAddr) -> u32 {
    let Some(ip) = local_ip_toward(peer) else {
        return 0;
    };
    #[cfg(windows)]
    {
        windows::mtu_by_ip(ip)
    }
    #[cfg(not(windows))]
    {
        iface_for(ip).map_or(0, |name| mtu_of(&name))
    }
}

/// The address this device sends to `to` from. A UDP `connect` is a route lookup: nothing is
/// sent. A v4-mapped `to` is looked up as v4, so the answer matches the interface list.
pub(crate) fn local_ip_toward(to: IpAddr) -> Option<IpAddr> {
    let to = to.to_canonical();
    let any: IpAddr = if to.is_ipv4() {
        std::net::Ipv4Addr::UNSPECIFIED.into()
    } else {
        std::net::Ipv6Addr::UNSPECIFIED.into()
    };
    let s = std::net::UdpSocket::bind((any, 0)).ok()?;
    s.connect((to, 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn mtu_of(iface: &str) -> u32 {
    std::fs::read_to_string(format!("/sys/class/net/{iface}/mtu"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// `SIOCGIFMTU`; refused reads as "the OS did not say".
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
fn mtu_of(iface: &str) -> u32 {
    use std::os::fd::AsRawFd;
    /// `struct ifreq` with the union read as `ifru_mtu`: 32 bytes.
    #[repr(C)]
    struct IfMtuReq {
        ifr_name: [libc::c_char; libc::IFNAMSIZ],
        ifr_mtu: libc::c_int,
        _rest: [u8; 12],
    }
    const SIOCGIFMTU: libc::c_ulong = 0xc020_6933;
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return 0;
    };
    let mut req = IfMtuReq {
        ifr_name: apple_ifname(iface),
        ifr_mtu: 0,
        _rest: [0; 12],
    };
    // SAFETY: `req` is the ioctl's documented 32-byte in/out record with a NUL-terminated
    // name. The fd outlives the call.
    let rc = unsafe { libc::ioctl(sock.as_raw_fd(), SIOCGIFMTU, &mut req) };
    if rc != 0 {
        return 0;
    }
    u32::try_from(req.ifr_mtu).unwrap_or(0)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos",
    windows
)))]
fn mtu_of(_iface: &str) -> u32 {
    0
}

/// `iface` as an `ifreq` name: truncated to fit, NUL-terminated.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
fn apple_ifname(iface: &str) -> [libc::c_char; libc::IFNAMSIZ] {
    let mut name = [0; libc::IFNAMSIZ];
    for (dst, src) in name.iter_mut().zip(iface.bytes().take(libc::IFNAMSIZ - 1)) {
        *dst = src as libc::c_char;
    }
    name
}

/// Wi-Fi has a `wireless/` directory, a NIC a `device/` link; anything else is
/// [`IFACE_KIND_OTHER`]. `speed` reads `-1` or nothing where the driver does not say.
/// Android is the same kernel; an app that may not read `/sys` gets "other" and `0`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn link_facts_of(iface: &str) -> LinkFacts {
    use super::{IFACE_KIND_ETHERNET, IFACE_KIND_OTHER, IFACE_KIND_WIFI};
    let dir = format!("/sys/class/net/{iface}");
    let kind = if std::path::Path::new(&format!("{dir}/wireless")).exists() {
        IFACE_KIND_WIFI
    } else if std::path::Path::new(&format!("{dir}/device")).exists() {
        IFACE_KIND_ETHERNET
    } else {
        IFACE_KIND_OTHER
    };
    let mbps = std::fs::read_to_string(format!("{dir}/speed"))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&s| s > 0)
        .map_or(0, |s| s as u32);
    LinkFacts { kind, mbps }
}

/// `SIOCGIFMEDIA`: the media word's type nibble says Wi-Fi or Ethernet; the subtype says the
/// speed of a twisted-pair port up to 10 Gbit/s, and any other port reads `0`. The ioctl is
/// refused on some Apple platforms, which reads as "the OS did not say".
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub fn link_facts_of(iface: &str) -> LinkFacts {
    use super::{IFACE_KIND_ETHERNET, IFACE_KIND_OTHER, IFACE_KIND_WIFI};
    use std::os::fd::AsRawFd;
    /// XNU's `ifmediareq32`: the list pointer has 32 bits, and null asks for no list.
    #[repr(C)]
    struct IfMediaReq {
        ifm_name: [libc::c_char; libc::IFNAMSIZ],
        ifm_current: libc::c_int,
        ifm_mask: libc::c_int,
        ifm_status: libc::c_int,
        ifm_active: libc::c_int,
        ifm_count: libc::c_int,
        ifm_ulist: u32,
    }
    const _: () = assert!(size_of::<IfMediaReq>() == 40);
    const SIOCGIFMEDIA: libc::c_ulong = 0xc028_6938;
    const IFM_NMASK: libc::c_int = 0x0000_00e0;
    const IFM_TMASK: libc::c_int = 0x0000_001f;
    const IFM_ETHER: libc::c_int = 0x20;
    const IFM_IEEE80211: libc::c_int = 0x80;
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return LinkFacts::default();
    };
    let mut req = IfMediaReq {
        ifm_name: apple_ifname(iface),
        ifm_current: 0,
        ifm_mask: 0,
        ifm_status: 0,
        ifm_active: 0,
        ifm_count: 0,
        ifm_ulist: 0,
    };
    // SAFETY: the request code is XNU's SIOCGIFMEDIA32: the kernel copies 40 bytes in and out,
    // the size of `req`, every one of them set. The name is NUL-terminated, the null list
    // makes the kernel copy no list, and the fd outlives the call.
    let rc = unsafe { libc::ioctl(sock.as_raw_fd(), SIOCGIFMEDIA, &mut req) };
    if rc != 0 {
        return LinkFacts::default();
    }
    let kind = match req.ifm_active & IFM_NMASK {
        IFM_IEEE80211 => IFACE_KIND_WIFI,
        IFM_ETHER => IFACE_KIND_ETHERNET,
        _ => IFACE_KIND_OTHER,
    };
    let mbps = match (kind, req.ifm_active & IFM_TMASK) {
        (IFACE_KIND_ETHERNET, 3) => 10,
        (IFACE_KIND_ETHERNET, 6) => 100,
        (IFACE_KIND_ETHERNET, 16) => 1_000,
        (IFACE_KIND_ETHERNET, 21) => 10_000,
        (IFACE_KIND_ETHERNET, 22) => 2_500,
        (IFACE_KIND_ETHERNET, 23) => 5_000,
        _ => 0,
    };
    LinkFacts { kind, mbps }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "tvos"
)))]
pub fn link_facts_of(_iface: &str) -> LinkFacts {
    LinkFacts::default()
}

/// `GetAdaptersAddresses`: the adapter holding the address says its `IfType` (Ethernet 6,
/// IEEE 802.11 71), `TransmitLinkSpeed` in bits per second, and `Mtu`. `GetIfEntry2` tells an
/// Ethernet port from a virtual adapter with the same `IfType`.
#[cfg(windows)]
mod windows {
    use super::super::{IFACE_KIND_ETHERNET, IFACE_KIND_OTHER, IFACE_KIND_WIFI};
    use super::LinkFacts;
    use std::net::IpAddr;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GetIfEntry2, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
    };
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };

    const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
    const IF_TYPE_IEEE80211: u32 = 71;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    /// `HardwareInterface`, the first bit field of the row's flags: the lowest bit.
    const HARDWARE_INTERFACE: u8 = 1;

    pub(super) fn link_facts_by_ip(ip: IpAddr) -> LinkFacts {
        adapter_by_ip(ip, |a| LinkFacts {
            kind: match a.IfType {
                IF_TYPE_ETHERNET_CSMACD if is_hardware(a) => IFACE_KIND_ETHERNET,
                IF_TYPE_IEEE80211 => IFACE_KIND_WIFI,
                _ => IFACE_KIND_OTHER,
            },
            mbps: (a.TransmitLinkSpeed / 1_000_000).min(u64::from(u32::MAX)) as u32,
        })
        .unwrap_or_default()
    }

    /// Whether a device provides the adapter. A VPN's adapter can state Ethernet's `IfType` with
    /// a speed its path does not have. An adapter Windows gives no row for counts as virtual.
    fn is_hardware(a: &IP_ADAPTER_ADDRESSES_LH) -> bool {
        let mut row = MIB_IF_ROW2 {
            InterfaceLuid: a.Luid,
            ..Default::default()
        };
        // SAFETY: `row` is one whole, initialized record that outlives the call, which reads
        // its LUID and fills the rest.
        let rc = unsafe { GetIfEntry2(&mut row) };
        rc == 0 && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0
    }

    pub(super) fn mtu_by_ip(ip: IpAddr) -> u32 {
        adapter_by_ip(ip, |a| a.Mtu).unwrap_or(0)
    }

    /// `field` of the adapter holding `ip`; `None` when none does or the list is unreadable.
    fn adapter_by_ip<T>(ip: IpAddr, field: impl Fn(&IP_ADAPTER_ADDRESSES_LH) -> T) -> Option<T> {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut len: u32 = 16 * 1024;
        // `u64` words: the adapter structs are read in place and are 8-aligned.
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buf.resize((len as usize).div_ceil(8), 0);
            // SAFETY: `buf` holds `len` bytes the call may fill; the list it writes is read
            // only while `buf` lives and only through pointers the call itself laid out.
            let rc = unsafe {
                GetAdaptersAddresses(
                    AF_UNSPEC as u32,
                    flags,
                    std::ptr::null(),
                    buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                    &mut len,
                )
            };
            match rc {
                0 => break,
                ERROR_BUFFER_OVERFLOW => continue,
                _ => return None,
            }
        }
        let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !adapter.is_null() {
            // SAFETY: every pointer walked here was written by `GetAdaptersAddresses` into
            // `buf`, which outlives the loop; each is checked for null before the read.
            let found = unsafe {
                let a = &*adapter;
                let mut unicast = a.FirstUnicastAddress;
                let mut hit = false;
                while !unicast.is_null() {
                    let sa = (*unicast).Address.lpSockaddr;
                    if !sa.is_null() {
                        let family = u32::from((*sa).sa_family);
                        let addr = if family == u32::from(AF_INET) {
                            let v4 = sa.cast::<SOCKADDR_IN>().read_unaligned();
                            Some(IpAddr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes()))
                        } else if family == u32::from(AF_INET6) {
                            let v6 = sa.cast::<SOCKADDR_IN6>().read_unaligned();
                            Some(IpAddr::from(v6.sin6_addr.u.Byte))
                        } else {
                            None
                        };
                        hit |= addr == Some(ip);
                    }
                    unicast = (*unicast).Next;
                }
                hit.then(|| field(a))
            };
            if found.is_some() {
                return found;
            }
            // SAFETY: as above; `Next` is null at the end of the list.
            adapter = unsafe { (*adapter).Next };
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one-walk lookup names the interface `if_addrs` names, for every address it lists.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    #[test]
    fn the_address_walk_names_what_if_addrs_names() {
        let listed = if_addrs::get_if_addrs().unwrap();
        assert!(!listed.is_empty());
        for i in &listed {
            let first = listed
                .iter()
                .find(|j| j.ip() == i.ip())
                .map(|j| j.name.clone());
            assert_eq!(iface_for(i.ip()), first, "{}", i.ip());
        }
        assert_eq!(
            iface_for(std::net::Ipv4Addr::new(192, 0, 2, 1).into()),
            None
        );
    }

    /// Loopback is above 1500 everywhere (Linux 65536, macOS 16384, Windows `u32::MAX`), so a
    /// reading of it proves the route lookup and this platform's reader.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn the_loopback_interface_reports_its_mtu() {
        assert!(mtu_toward(std::net::Ipv4Addr::LOCALHOST.into()) > 1500);
    }
    /// The loopback adapter is always there: finding it walks the adapter list.
    #[cfg(windows)]
    #[test]
    fn the_loopback_address_names_an_adapter() {
        let facts = link_facts(std::net::Ipv4Addr::LOCALHOST.into());
        assert_eq!(facts.kind, crate::transport::IFACE_KIND_OTHER);
    }
}

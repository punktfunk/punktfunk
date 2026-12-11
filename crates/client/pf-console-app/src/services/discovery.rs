//! LAN discovery by mDNS legacy unicast (RFC 6762 §6.7): a PTR query from an ephemeral port,
//! which responders answer straight back to that port, so the title never binds UDP 5353 as a
//! full mDNS daemon must. The host's responder answers such queries.
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use punktfunk_core::discovery::advert_from_txt;
pub use punktfunk_core::discovery::DiscoveredHost;

/// mDNS service type punktfunk hosts advertise.
const SERVICE_TYPE: &str = "_punktfunk._udp.local.";

const MDNS_GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);

/// The host one resolved advert describes, by core's parse ([`advert_from_txt`]), with the
/// fingerprint kept only as 32 bytes of lowercase hex. `None` for another service sharing the
/// type, or an advert with no IPv4 address. An advert is unauthenticated: only the host's
/// approval of this console makes it a pairing.
pub fn advert<'a>(
    fullname: &str,
    port: u16,
    v4: &[Ipv4Addr],
    txt: impl Fn(&str) -> Option<&'a str>,
) -> Option<DiscoveredHost> {
    use crate::services::store::shared;
    let mut host = advert_from_txt(fullname, port, v4, txt)?;
    host.fp_hex = shared::parse_fp(&host.fp_hex)
        .map(|fp| pf_client_core::trust::hex(&fp))
        .unwrap_or_default();
    Some(host)
}

/// The question every round asks: PTR for [`SERVICE_TYPE`], class IN with the unicast-response
/// bit, from a querier whose source port alone already makes the answer unicast.
fn query() -> Vec<u8> {
    // ID 0, standard query, one question.
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in SERVICE_TYPE.trim_end_matches('.').split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 12, 0x80, 0x01]);
    q
}

/// The records of one or more answers, owner names lowercased (DNS compares them so).
#[derive(Default)]
struct Records {
    /// (owner, target) of each PTR.
    ptr: Vec<(String, String)>,
    /// Instance → (port, target host).
    srv: HashMap<String, (u16, String)>,
    /// Instance → TXT keys (lowercased) and values.
    txt: HashMap<String, HashMap<String, String>>,
    /// Host → IPv4 addresses.
    a: HashMap<String, Vec<Ipv4Addr>>,
}

fn be16(msg: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes([
        *msg.get(at)?,
        *msg.get(at + 1)?,
    ])))
}

/// The name at `start` as dotted text with a trailing dot, and where the record goes on after
/// it. Follows compression pointers, a bounded number of them.
fn read_name(msg: &[u8], start: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut pos = start;
    let mut after = None;
    for _ in 0..128 {
        let len = usize::from(*msg.get(pos)?);
        match len & 0xc0 {
            0xc0 => {
                after.get_or_insert(pos + 2);
                pos = ((len & 0x3f) << 8) | usize::from(*msg.get(pos + 1)?);
            }
            0 if len == 0 => {
                name.push('.');
                return Some((name, after.unwrap_or(pos + 1)));
            }
            0 => {
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(&String::from_utf8_lossy(msg.get(pos + 1..pos + 1 + len)?));
                pos += 1 + len;
            }
            _ => return None,
        }
    }
    None
}

/// TXT strings as `key=value` (a bare key reads as empty), keys lowercased.
fn txt_strings(mut rdata: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    while let Some((&len, rest)) = rdata.split_first() {
        let Some(s) = rest.get(..usize::from(len)) else {
            break;
        };
        let s = String::from_utf8_lossy(s);
        let (k, v) = s.split_once('=').unwrap_or((&s, ""));
        if !k.is_empty() {
            out.entry(k.to_ascii_lowercase())
                .or_insert_with(|| v.to_string());
        }
        rdata = &rest[usize::from(len)..];
    }
    out
}

impl Records {
    /// Folds in one mDNS response; anything else (a query, a truncated packet) adds nothing.
    fn add(&mut self, msg: &[u8]) -> Option<()> {
        if be16(msg, 2)? & 0x8000 == 0 {
            return None;
        }
        let (questions, records) = (
            be16(msg, 4)?,
            be16(msg, 6)? + be16(msg, 8)? + be16(msg, 10)?,
        );
        let mut pos = 12;
        for _ in 0..questions {
            pos = read_name(msg, pos)?.1 + 4;
        }
        for _ in 0..records {
            let (owner, p) = read_name(msg, pos)?;
            let (rtype, len) = (be16(msg, p)?, be16(msg, p + 8)?);
            let at = p + 10;
            let rdata = msg.get(at..at + len)?;
            let owner = owner.to_ascii_lowercase();
            match rtype {
                1 if len == 4 => {
                    let ip = Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]);
                    let ips = self.a.entry(owner).or_default();
                    if !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
                12 => {
                    if let Some((target, _)) = read_name(msg, at) {
                        let ptr = (owner, target);
                        if !self.ptr.contains(&ptr) {
                            self.ptr.push(ptr);
                        }
                    }
                }
                16 => {
                    self.txt.insert(owner, txt_strings(rdata));
                }
                33 if len >= 6 => {
                    if let Some((target, _)) = read_name(msg, at + 6) {
                        let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                        self.srv.insert(owner, (port, target.to_ascii_lowercase()));
                    }
                }
                _ => {}
            }
            pos = at + len;
        }
        Some(())
    }

    /// Every advertised instance the records resolve to an IPv4 address and a port and core's
    /// parse takes for a punktfunk host, as `(instance, host)`.
    fn hosts(&self) -> Vec<(String, DiscoveredHost)> {
        let service = SERVICE_TYPE.to_ascii_lowercase();
        let mut out = Vec::new();
        for (owner, instance) in &self.ptr {
            if *owner != service {
                continue;
            }
            let key = instance.to_ascii_lowercase();
            let Some((port, target)) = self.srv.get(&key) else {
                continue;
            };
            let candidates = self.a.get(target).map(Vec::as_slice).unwrap_or_default();
            let txt = self.txt.get(&key);
            let get = |k: &str| txt?.get(k).map(String::as_str);
            if let Some(host) = advert(instance, *port, candidates, get) {
                out.push((key, host));
            }
        }
        out
    }
}

/// The first re-query; each later one waits twice as long, up to [`QUERY_MAX`].
const QUERY_FIRST: Duration = Duration::from_secs(1);
const QUERY_MAX: Duration = Duration::from_secs(16);

/// How long an advert counts after it was last heard. [`Discovery`] re-asks at least every
/// 16 s (`QUERY_MAX`) and a live host answers each time, so three missed answers mean it left.
pub const ADVERT_FOR: Duration = Duration::from_secs(3 * QUERY_MAX.as_secs());

/// Folds what a poll resolved into the adverts heard so far, one per address and port, each
/// stamped `now`, and drops every advert not heard for [`ADVERT_FOR`]. `true` when the list
/// changed.
pub fn hear(
    heard: &mut Vec<(DiscoveredHost, Instant)>,
    arrived: Vec<DiscoveredHost>,
    now: Instant,
) -> bool {
    let changed = !arrived.is_empty();
    for host in arrived {
        heard.retain(|(d, _)| (d.addr.as_str(), d.port) != (host.addr.as_str(), host.port));
        heard.push((host, now));
    }
    let before = heard.len();
    heard.retain(|(_, at)| now.saturating_duration_since(*at) < ADVERT_FOR);
    changed | (heard.len() != before)
}

/// A running browse for punktfunk hosts, drained from the menu tick. No thread of its own:
/// each [`poll`](Self::poll) reads what has arrived and re-asks when due. What keeps discovery
/// off the network during a stream is the console service dropping this when the menu loop
/// exits.
pub struct Discovery {
    socket: UdpSocket,
    records: Records,
    /// Instances already handed out since the last query.
    reported: HashSet<String>,
    next_query: Instant,
    interval: Duration,
}

impl Discovery {
    /// `None` if the socket won't open or the first query won't send: discovery is then
    /// simply absent.
    pub fn start() -> Option<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            .and_then(|s| s.set_nonblocking(true).map(|()| s))
            .inspect_err(|e| tracing::error!("mdns: no query socket: {e}"))
            .ok()?;
        let mut d = Self {
            socket,
            records: Records::default(),
            reported: HashSet::new(),
            next_query: Instant::now(),
            interval: QUERY_FIRST,
        };
        d.ask()
            .inspect_err(|e| tracing::error!("mdns: query for {SERVICE_TYPE} failed: {e}"))
            .ok()?;
        tracing::debug!(
            "mdns: asking for {SERVICE_TYPE} from {:?}",
            d.socket.local_addr()
        );
        Some(d)
    }

    /// Sends the question again and starts a fresh set of answers, so a host that moved or
    /// left is not reported from old records.
    fn ask(&mut self) -> std::io::Result<()> {
        self.socket.send_to(&query(), MDNS_GROUP)?;
        self.records = Records::default();
        self.reported.clear();
        self.next_query = Instant::now() + self.interval;
        self.interval = (self.interval * 2).min(QUERY_MAX);
        Ok(())
    }

    /// Hosts resolved since the last call, re-asking when due. Empty on almost every tick.
    pub fn poll(&mut self) -> Vec<DiscoveredHost> {
        if Instant::now() >= self.next_query {
            if let Err(e) = self.ask() {
                tracing::debug!("mdns: re-query failed: {e}");
            }
        }
        let mut buf = [0u8; 9000];
        let mut heard = false;
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, _)) => heard |= self.records.add(&buf[..n]).is_some(),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    tracing::debug!("mdns: read failed: {e}");
                    break;
                }
            }
        }
        if !heard {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (key, host) in self.records.hosts() {
            if self.reported.insert(key) {
                tracing::info!(
                    "mdns: resolved {} at {}:{}",
                    host.name,
                    host.addr,
                    host.port
                );
                found.push(host);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host's TXT strings are input: the OS chain is lowercased, bounded and stripped to
    /// the mark charset, MACs split on commas with blanks dropped, a bad port reads as absent.
    #[test]
    fn txt_fields_are_bounded_and_never_trusted() {
        let h = &resolve(&[
            "mgmt=47990",
            "mac=aa:bb:cc:dd:ee:ff, , 11:22:33:44:55:66",
            "os=Linux/Fedora/Bazzite",
        ])[0];
        assert_eq!(h.mgmt_port, Some(47990));
        assert_eq!(h.mac, vec!["aa:bb:cc:dd:ee:ff", "11:22:33:44:55:66"]);
        assert_eq!(h.os, "linux/fedora/bazzite");
        let h = &resolve(&["mgmt=port", "os=a/b/c/d/e/f/g"])[0];
        assert_eq!(h.mgmt_port, None);
        assert!(h.mac.is_empty());
        assert_eq!(h.os, "a/b/c/d/e", "five tokens at most");
        assert_eq!(resolve(&["os=../Win dows!//"])[0].os, "windows");
        let long = format!("os={}", "x".repeat(40));
        assert_eq!(resolve(&[&long])[0].os, "x".repeat(32));
    }

    #[test]
    fn advertised_fp_is_canonical_or_empty() {
        let fp = "0C619FF7FCFBD520CC58909DEBF62500A79835877013728AC40C3EC1554A7D3B";
        let fp_of = |txt: &str| resolve(&[txt])[0].fp_hex.clone();
        assert_eq!(fp_of(&format!("fp={fp}")), fp.to_lowercase());
        assert_eq!(fp_of("fp=0c61"), "");
        assert_eq!(fp_of(&format!("fp={}", "zz".repeat(32))), "");
        assert_eq!(fp_of("odd"), "");
    }

    /// The host's ML-DSA-87 pin travels with the advert, so a saved host that rolled over to
    /// it is still recognised.
    #[test]
    fn an_advert_carries_the_post_quantum_pin() {
        let pq = "ab".repeat(32);
        assert_eq!(resolve(&[&format!("pq={pq}")])[0].pq_hex, pq);
    }

    /// A legacy-unicast query with our service name: ID 0, one question, PTR, IN plus the
    /// unicast-response bit.
    #[test]
    fn the_query_asks_for_a_unicast_ptr() {
        let mut want = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        want.extend_from_slice(b"\x0a_punktfunk\x04_udp\x05local\x00");
        want.extend_from_slice(&[0, 12, 0x80, 0x01]);
        assert_eq!(query(), want);
    }

    fn record(out: &mut Vec<u8>, owner: &[u8], rtype: u16, rdata: &[u8]) {
        out.extend_from_slice(owner);
        out.extend_from_slice(&rtype.to_be_bytes());
        out.extend_from_slice(&[0, 1, 0, 0, 0, 10]);
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(rdata);
    }

    /// A legacy unicast answer as mdns-sd sends one: the question echoed, the PTR, then SRV,
    /// TXT and A as additionals, names compressed against earlier ones.
    fn answer() -> Vec<u8> {
        answer_with(&["mgmt=47990", "os=Linux", "addr=192.168.0.9", "odd"])
    }

    /// [`answer`] with these TXT strings.
    fn answer_with(txt: &[&str]) -> Vec<u8> {
        let mut m = vec![0, 0, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 3];
        // Question at 12: "_punktfunk._udp.local." PTR.
        m.extend_from_slice(b"\x0a_punktfunk\x04_udp\x05local\x00");
        m.extend_from_slice(&[0, 12, 0, 1]);
        // PTR → "PC._punktfunk._udp.local." (instance label, then a pointer to offset 12).
        let instance_at = m.len() + 2 + 10;
        record(&mut m, &[0xc0, 12], 12, b"\x02PC\xc0\x0c");
        // SRV for the instance: port 9777, target "pc.local." ("pc", then "local" at 28).
        let mut srv = vec![0, 0, 0, 0, 0x26, 0x31];
        srv.extend_from_slice(b"\x02pc\xc0\x1c");
        let instance = [0xc0, instance_at as u8];
        let target_at = m.len() + 2 + 10 + 6;
        record(&mut m, &instance, 33, &srv);
        let txt: Vec<u8> = txt
            .iter()
            .flat_map(|s| std::iter::once(s.len() as u8).chain(s.bytes()))
            .collect();
        record(&mut m, &instance, 16, &txt);
        record(&mut m, &[0xc0, target_at as u8], 1, &[192, 168, 0, 9]);
        m
    }

    #[test]
    fn a_legacy_answer_resolves_to_a_host() {
        let mut r = Records::default();
        assert!(r.add(&answer()).is_some());
        let hosts = r.hosts();
        assert_eq!(hosts.len(), 1);
        let (key, h) = &hosts[0];
        assert_eq!(key, "pc._punktfunk._udp.local.");
        assert_eq!(h.name, "PC");
        assert_eq!(h.port, 9777);
        assert_eq!(h.addr, "192.168.0.9");
        assert_eq!(h.mgmt_port, Some(47990));
        assert_eq!(h.os, "linux");
    }

    #[test]
    fn queries_and_broken_packets_add_nothing() {
        let mut r = Records::default();
        assert!(r.add(&query()).is_none(), "a query is not an answer");
        let a = answer();
        for cut in [3, 12, 20, a.len() - 1] {
            let _ = r.add(&a[..cut]);
        }
        assert!(r.hosts().is_empty());
        // A pointer that points at itself ends, it does not spin.
        assert!(read_name(&[0xc0, 0], 0).is_none());
    }

    #[test]
    fn an_answer_split_across_packets_still_resolves() {
        let a = answer();
        let mut first = a.clone();
        // Same packet with only the question and PTR: SRV/TXT/A come in the next one.
        first[11] = 0;
        let mut r = Records::default();
        r.add(&first);
        assert!(r.hosts().is_empty());
        r.add(&a);
        assert_eq!(r.hosts().len(), 1);
    }

    /// The hosts one answer with these TXT strings resolves to.
    fn resolve(txt: &[&str]) -> Vec<DiscoveredHost> {
        let mut r = Records::default();
        r.add(&answer_with(txt));
        r.hosts().into_iter().map(|(_, host)| host).collect()
    }

    /// Another service sharing the type is no host; a punktfunk `proto`, or none from an older
    /// host, is.
    #[test]
    fn an_advert_of_another_protocol_is_no_host() {
        assert!(resolve(&["proto=sunshine/1"]).is_empty());
        for proto in ["proto=punktfunk/2", "proto=punktfunk/1", "odd"] {
            assert_eq!(resolve(&[proto]).len(), 1, "{proto}");
        }
    }

    /// Port 0 names no management API: the record keeps the port it has, or the default.
    #[test]
    fn a_zero_management_port_reads_as_absent() {
        assert_eq!(resolve(&["mgmt=0"])[0].mgmt_port, None);
        assert_eq!(resolve(&["mgmt=47990"])[0].mgmt_port, Some(47990));
    }

    /// One advert per address, as a fresh resolve gives it.
    fn advert_at(ip: [u8; 4]) -> DiscoveredHost {
        advert(
            "PC._punktfunk._udp.local.",
            9777,
            &[Ipv4Addr::from(ip)],
            |_| None,
        )
        .unwrap()
    }

    /// A host that answers every query stays listed; one that stopped answering drops off once
    /// three query periods pass without it.
    #[test]
    fn an_advert_not_heard_for_three_query_periods_drops_off() {
        let start = Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let (desk, couch) = (advert_at([192, 168, 0, 9]), advert_at([192, 168, 0, 10]));
        let mut heard = Vec::new();
        assert!(hear(&mut heard, vec![desk.clone(), couch], at(0)));
        assert!(hear(&mut heard, vec![desk.clone()], at(16)));
        assert!(hear(&mut heard, vec![desk.clone()], at(32)));
        assert!(
            !hear(&mut heard, Vec::new(), at(47)),
            "within three periods both count"
        );
        assert_eq!(heard.len(), 2);
        assert!(
            hear(&mut heard, Vec::new(), at(48)),
            "the host that left drops off"
        );
        let addrs: Vec<&str> = heard.iter().map(|(d, _)| d.addr.as_str()).collect();
        assert_eq!(addrs, ["192.168.0.9"]);
        assert!(hear(&mut heard, vec![desk], at(48)));
        assert_eq!(heard.len(), 1, "a host heard again replaces its own advert");
    }
}

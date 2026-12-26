//! The store and the links on their own, and the registration loop against the invite server's
//! own logic ([`pf_invite::relay::Relay`]) over loopback sockets.

use super::server::{run, REGISTER_EVERY};
use super::*;
use pf_invite::relay::{Config, Relay};
use pf_invite::Message;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;

pub(super) const GRANT: Grant = Grant {
    grants: 0x3f,
    secs: Some(3600),
    until_disconnect: false,
    with_invite: false,
    shares_screen: false,
};

fn named_host(name: &str) -> LinkHost<'_> {
    LinkHost { pq: "cd", name }
}

fn open_at(path: PathBuf, server: impl Fn() -> String + Send + Sync + 'static) -> Invites {
    open_with(path, server, no_devices())
}

pub(super) fn open_with(
    path: PathBuf,
    server: impl Fn() -> String + Send + Sync + 'static,
    np: Arc<NativePairing>,
) -> Invites {
    Invites::open(path, server, || None, named_host("PC"), np, displays())
}

/// Display settings of a host whose operator saved none.
pub(crate) fn displays() -> &'static DisplayPolicyStore {
    let path = crate::test_support::scratch().join("display-settings.json");
    Box::leak(Box::new(DisplayPolicyStore::load_from(path)))
}

/// What a seat's host answers a request to make an invite.
pub(crate) fn seat_refusal() -> Code {
    Code("invite_seats")
}

/// An empty pairing store that saves nothing a test reads.
fn no_devices() -> Arc<NativePairing> {
    let path = crate::test_support::scratch().join("paired.json");
    Arc::new(NativePairing::load_with(Some(path), None, false).unwrap())
}

/// The setting of a host whose operator chose a server.
pub(crate) fn chosen() -> String {
    "invite.example.org".into()
}

fn file() -> PathBuf {
    crate::test_support::scratch().join("invites.json")
}

/// The invites in the file.
fn kept(path: &std::path::Path) -> Vec<Invite> {
    let kept: Kept = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    kept.invites
}

pub(crate) fn in_an_hour() -> i64 {
    crate::clock::unix_secs() + 3600
}

#[test]
fn an_invite_survives_a_restart_in_an_owner_only_file() {
    let path = file();
    let made = open_at(path.clone(), chosen)
        .create(in_an_hour(), GRANT)
        .unwrap();
    let again = open_at(path.clone(), chosen);
    let [kept] = &again.list()[..] else {
        panic!("one invite")
    };
    assert_eq!(kept.id, made.id);
    assert_eq!((kept.secret, kept.token), (made.secret, made.token));
    assert_eq!(kept.expires_unix, made.expires_unix);
    assert!(kept.grant == GRANT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(again.close(&made.id).unwrap());
    assert!(!again.close(&made.id).unwrap());
    assert!(open_at(path, chosen).list().is_empty());
}

#[test]
fn a_joiner_is_expected_until_the_last_sharing_invite_ends() {
    let invites = open_at(file(), chosen);
    let until = || invites.state().sharing_until();
    let now = crate::clock::unix_secs();
    invites.create(now + 9000, GRANT).unwrap();
    assert_eq!(until(), 0, "its devices get a screen of their own");
    let made = [60, 3600].map(|secs| invites.create(now + secs, Grant::DEFAULT).unwrap());
    assert_eq!(until(), now + 3600);
    invites.close(&made[1].id).unwrap();
    assert_eq!(until(), now + 60);
}

#[test]
fn an_ended_invite_is_not_open() {
    let invites = open_at(file(), chosen);
    let now = crate::clock::unix_secs();
    invites.create(now, GRANT).unwrap();
    let open = invites.create(now + 3600, GRANT).unwrap();
    let ids: Vec<_> = invites.list().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, [open.id]);
}

#[test]
fn a_failed_save_leaves_the_invites_as_they_were() {
    // The store's own path is a directory, so no file can take its place.
    let path = file();
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("in the way"), "").unwrap();
    let invites = open_at(path, chosen);
    assert!(invites.create(in_an_hour(), GRANT).is_err());
    assert!(invites.list().is_empty());
}

#[test]
fn the_link_names_the_server_the_host_and_its_pins() {
    let server = || " invite.example.org:9000 ".into();
    let invites = Invites::open(
        file(),
        server,
        || None,
        named_host("Anna's PC"),
        no_devices(),
        displays(),
    );
    let mut invite = invites.create(in_an_hour(), GRANT).unwrap();
    (invite.token, invite.secret) = ([0x70; 16], *b"0123456789");
    let (link, web) = invites.links(&invite);
    let rest =
        "GQZNAB3Z3YYDH95360RK4CSM6MV3EE1S?server=invite.example.org:9000&pq=cd&name=Anna%27s%20PC";
    assert_eq!(link, format!("punktfunk://invite/{rest}"));
    assert_eq!(web, format!("https://punktfunk.unom.io/invite#{rest}"));
    let code = link["punktfunk://invite/".len()..].split('?').next();
    assert_eq!(
        pf_invite::parse_link_code(code.unwrap()),
        Some(invite.code())
    );
}

#[test]
fn a_host_name_in_a_link_keeps_only_unreserved_characters() {
    assert_eq!(query_value("aZ09-._~"), "aZ09-._~");
    assert_eq!(query_value(":@&=+#'"), "%3A%40%26%3D%2B%23%27");
    assert_eq!(query_value("Büro PC"), "B%C3%BCro%20PC");
}

#[test]
fn an_invite_closes_once_the_setting_names_another_server() {
    let path = file();
    let setting = Arc::new(Mutex::new(chosen()));
    let read = setting.clone();
    let invites = open_at(path.clone(), move || read.lock().unwrap().clone());
    let set = |to: &str| {
        *setting.lock().unwrap() = to.into();
        invites.server_changed();
    };
    let invite = invites.create(in_an_hour(), GRANT).unwrap();
    // The same server, spelled another way.
    set("Invite.Example.org:9770 ");
    assert_eq!(invites.list().len(), 1);
    assert!(invites
        .links(&invite)
        .0
        .contains("?server=invite.example.org&"));
    set("other.example.org");
    assert!(invites.list().is_empty());
    invites.create(in_an_hour(), GRANT).unwrap();
    set("");
    assert!(invites.list().is_empty());

    // Across a restart.
    set("invite.example.org");
    invites.create(in_an_hour(), GRANT).unwrap();
    assert_eq!(open_at(path.clone(), chosen).list().len(), 1);
    let other = || "other.example.org".into();
    assert!(open_at(path.clone(), other).list().is_empty());
    assert!(kept(&path).is_empty());
}

#[test]
fn a_server_is_a_name_with_an_optional_port() {
    assert_eq!(
        parse_server(" invite.example.org "),
        Some(("invite.example.org", 9770))
    );
    assert_eq!(parse_server("192.0.2.7:99"), Some(("192.0.2.7", 99)));
    for bad in [
        "",
        ":99",
        "a:0",
        "a:99999",
        "a:b",
        "[::1]:99",
        "::1",
        "a b",
        "a_b",
        "a/b",
        "a&pq=1",
        "https://a",
    ] {
        assert_eq!(parse_server(bad), None, "{bad}");
    }
}

#[test]
fn an_unanswered_packet_is_sent_again_after_a_growing_wait() {
    let every = Duration::from_secs(20);
    let waits: Vec<_> = (0..6).map(|n| backoff(n, every).as_secs()).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 20]);
    assert_eq!(backoff(u32::MAX, every), every);
}

/// The address of the router in front of a host ([`FakeServer::put_behind_a_router`]): one for
/// documentation, which no device dials.
const ROUTER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));

/// An invite server on a loopback socket, with a clock the test can move on.
pub(crate) struct FakeServer {
    pub(crate) addr: SocketAddr,
    relay: Mutex<Relay>,
    start: std::time::Instant,
    skew: Mutex<Duration>,
    /// The kinds of packet that arrived, in order.
    pub(super) got: Mutex<Vec<&'static str>>,
    /// Where each packet in `got` came from.
    from: Mutex<Vec<SocketAddr>>,
    /// The host the server sees at [`ROUTER`].
    behind: Mutex<Option<SocketAddr>>,
    /// The only protocol version it speaks, when that is not ours.
    version: Mutex<Option<u8>>,
    /// Every packet it sent, in order.
    sent: Mutex<Vec<Vec<u8>>>,
}

impl FakeServer {
    /// `answers`: false for a server that only listens.
    pub(crate) fn start(answers: bool) -> Arc<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        // The test asks about a registration far more often than a device knocks.
        let mut config = Config::default();
        config.per_source.burst = 100_000;
        let server = Arc::new(FakeServer {
            addr: socket.local_addr().unwrap(),
            relay: Mutex::new(Relay::new(config, [7; 32])),
            start: std::time::Instant::now(),
            skew: Mutex::default(),
            got: Mutex::default(),
            from: Mutex::default(),
            behind: Mutex::default(),
            version: Mutex::default(),
            sent: Mutex::default(),
        });
        let this = server.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 2048];
            while let Ok((len, from)) = socket.recv_from(&mut buf) {
                this.got.lock().unwrap().push(kind(&buf[..len]));
                this.from.lock().unwrap().push(from);
                if !answers {
                    continue;
                }
                for (to, packet) in this.handle(from, &buf[..len]) {
                    let _ = socket.send_to(&packet, to);
                    this.sent.lock().unwrap().push(packet);
                }
            }
        });
        server
    }

    fn handle(&self, from: SocketAddr, datagram: &[u8]) -> Vec<(SocketAddr, Vec<u8>)> {
        let now = self.start.elapsed() + *self.skew.lock().unwrap();
        let behind = *self.behind.lock().unwrap();
        let outside = |host: SocketAddr| SocketAddr::new(ROUTER, host.port());
        let seen = behind.filter(|host| *host == from).map_or(from, outside);
        if let Some(v) = *self.version.lock().unwrap() {
            let (lowest, highest) = (v, v);
            let mut answer = Message::Unsupported { lowest, highest }.encode();
            answer[5] = v;
            return vec![(from, answer)];
        }
        let mut out = Vec::new();
        let mut relay = self.relay.lock().unwrap();
        relay.handle(now, seen, datagram, &mut out);
        if let Some(host) = behind {
            let to_host = out.iter_mut().filter(|(to, _)| *to == outside(host));
            to_host.for_each(|(to, _)| *to = host);
        }
        out
    }

    /// Shows the server `host` at the address of a router of its own. A device on this machine
    /// then shares no router with it, so the two meet at the address the server saw the device
    /// at, and not at an address of the machine's network.
    pub(crate) fn put_behind_a_router(&self, host: SocketAddr) {
        *self.behind.lock().unwrap() = Some(host);
    }

    /// The kinds of packet that came from this machine's socket on `port`, in order.
    pub(crate) fn got_from(&self, port: u16) -> Vec<&'static str> {
        let (got, from) = (self.got.lock().unwrap(), self.from.lock().unwrap());
        let all = got.iter().zip(from.iter());
        all.filter(|(_, from)| from.port() == port)
            .map(|(kind, _)| *kind)
            .collect()
    }

    /// What it passed on to the devices of the invite with `keys`, in order.
    #[cfg(target_os = "linux")]
    pub(crate) fn answers(&self, keys: &pf_invite::seal::Keys) -> Vec<Answer> {
        let sent = self.sent.lock().unwrap();
        let answer = |packet: &Vec<u8>| match Message::decode(packet) {
            Ok(Message::AnswerFwd { knock_id, sealed }) => keys.open_answer(&knock_id, sealed),
            _ => None,
        };
        sent.iter().filter_map(answer).collect()
    }

    /// Whether a device's knock on `invite` is passed on to a host.
    fn knows(&self, invite: &Invite) -> bool {
        let device: SocketAddr = "192.0.2.9:5000".parse().unwrap();
        let hello = self.handle(device, &Message::Hello.encode());
        let Ok(Message::Cookie { cookie, .. }) = Message::decode(&hello[0].1) else {
            panic!("a cookie")
        };
        let knock = Message::Knock {
            cookie,
            invite_id: invite.wire_id(),
            knock_id: [1; 16],
            sealed: &[2; 100],
        };
        let out = self.handle(device, &knock.encode());
        kind(&out[0].1) == "KnockFwd"
    }

    fn count(&self, kind: &str) -> usize {
        let got = self.got.lock().unwrap();
        got.iter().filter(|k| **k == kind).count()
    }
}

fn kind(datagram: &[u8]) -> &'static str {
    match Message::decode(datagram) {
        Ok(Message::Hello) => "Hello",
        Ok(Message::Register { .. }) => "Register",
        Ok(Message::Unregister { .. }) => "Unregister",
        Ok(Message::KnockFwd { .. }) => "KnockFwd",
        _ => "other",
    }
}

/// A host's invites and its running registration loop, on the socket of a real QUIC endpoint.
pub(crate) struct FakeHost {
    pub(crate) invites: Arc<Invites>,
    setting: Arc<Mutex<String>>,
    pub(super) refused: Arc<Mutex<Option<Code>>>,
    pub(crate) addr: SocketAddr,
    _endpoint: quinn::Endpoint,
}

impl FakeHost {
    pub(crate) fn start(server: &FakeServer, every: Duration) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let certs = crate::identity::ephemeral().unwrap().certs().unwrap();
        let (endpoint, socket, packets) =
            punktfunk_core::quic::endpoint::server_shared_with_invites(
                "127.0.0.1:0".parse().unwrap(),
                certs,
                Duration::from_secs(5),
                &[b"test"],
            )
            .unwrap();
        let setting = Arc::new(Mutex::new(server.addr.to_string()));
        let refused = Arc::new(Mutex::new(None));
        let (chosen, why) = (setting.clone(), refused.clone());
        let invites = Arc::new(Invites::open(
            file(),
            move || chosen.lock().unwrap().clone(),
            move || *why.lock().unwrap(),
            named_host("PC"),
            no_devices(),
            displays(),
        ));
        let addr = socket.local_addr().unwrap();
        tokio::spawn(run(invites.clone(), Arc::new(socket), packets, every));
        FakeHost {
            invites,
            setting,
            refused,
            addr,
            _endpoint: endpoint,
        }
    }

    /// Waits until the loop takes asks for a path.
    pub(crate) async fn opens_paths(&self) {
        let ready = || self.invites.asks.lock().unwrap().is_some();
        eventually("the loop runs", ready).await;
    }

    fn state(&self) -> InviteState {
        self.invites.list()[0].state()
    }
}

/// Whether the name of the invite server resolved, which a seat's host is told.
pub(crate) fn knows_server(invites: &Invites) -> bool {
    invites.state().server_addr.is_some()
}

pub(crate) async fn eventually(what: &str, holds: impl Fn() -> bool) {
    for _ in 0..500 {
        if holds() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not within 5 s: {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_contacts_the_server_only_while_an_invite_is_open() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_millis(200));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(server.got.lock().unwrap().is_empty());

    let made = std::time::Instant::now();
    let first = host.invites.create(in_an_hour(), GRANT).unwrap();
    let second = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("both registered", || {
        let open = host.invites.list();
        open.iter().all(|i| i.state() == InviteState::Registered)
    })
    .await;
    assert!(made.elapsed() < Duration::from_secs(1));
    assert_eq!(
        host.invites.seen_at().iter().collect::<Vec<_>>(),
        [host.addr]
    );
    assert!(server.knows(&first) && server.knows(&second));
    eventually("registered again", || server.count("Register") >= 8).await;

    assert!(host.invites.close(&first.id).unwrap());
    eventually("the first forgotten", || !server.knows(&first)).await;
    assert!(server.knows(&second));
    assert!(host.invites.close(&second.id).unwrap());
    eventually("the second forgotten", || !server.knows(&second)).await;
    assert_eq!(server.count("Unregister"), 2);
    let sent = server.got.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(server.got.lock().unwrap().len(), sent);
    assert_eq!(host.invites.seen_at(), Addrs::default());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cookie_the_server_no_longer_takes_is_renewed() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_millis(200));
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("registered", || server.knows(&invite)).await;
    *server.skew.lock().unwrap() = Duration::from_secs(300);
    assert!(!server.knows(&invite));
    eventually("registered with a new cookie", || server.knows(&invite)).await;
    assert_eq!(server.count("Hello"), 1);
    assert_eq!(host.state(), InviteState::Registered);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_with_an_old_cookie_unregisters_with_the_new_one() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, REGISTER_EVERY);
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("registered", || host.state() == InviteState::Registered).await;
    *server.skew.lock().unwrap() = Duration::from_secs(300);
    host.invites.close(&invite.id).unwrap();
    eventually("sent again", || server.count("Unregister") == 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invite_that_ends_is_unregistered_and_leaves_the_file() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_millis(200));
    let soon = crate::clock::unix_secs() + 2;
    let invite = host.invites.create(soon, GRANT).unwrap();
    eventually("registered", || server.knows(&invite)).await;
    eventually("forgotten", || !server.knows(&invite)).await;
    assert!(kept(&host.invites.path).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_server_setting_unregisters_the_invites_at_the_old_one() {
    let (old, new) = (FakeServer::start(true), FakeServer::start(true));
    let host = FakeHost::start(&old, REGISTER_EVERY);
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("registered", || old.knows(&invite)).await;
    *host.setting.lock().unwrap() = new.addr.to_string();
    host.invites.server_changed();
    eventually("forgotten", || !old.knows(&invite)).await;
    assert!(new.got.lock().unwrap().is_empty());
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("at the new server", || new.knows(&invite)).await;
}

/// A reason to take no part in invites that comes while the host runs ends the registration, and
/// its passing renews it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_begins_to_refuse_leaves_the_server() {
    let server = FakeServer::start(true);
    let host = FakeHost::start(&server, Duration::from_millis(100));
    let invite = host.invites.create(in_an_hour(), GRANT).unwrap();
    eventually("registered", || server.knows(&invite)).await;
    *host.refused.lock().unwrap() = Some(Code("invite_pairing_off"));
    eventually("forgotten", || !server.knows(&invite)).await;
    let sent = server.got.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(server.got.lock().unwrap().len(), sent);
    *host.refused.lock().unwrap() = None;
    eventually("registered again", || server.knows(&invite)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_never_answers_shows_on_the_invite() {
    let server = FakeServer::start(false);
    let host = FakeHost::start(&server, Duration::from_millis(50));
    host.invites.create(in_an_hour(), GRANT).unwrap();
    assert_eq!(host.state(), InviteState::Connecting);
    eventually("no answer", || host.state() == InviteState::NoAnswer).await;
}

/// Either side may be the older one, from the start or after the other's update. Once both speak
/// one version, the invite works without a click.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_of_another_version_shows_which_side_to_update() {
    let server = FakeServer::start(true);
    let speaks = |version| *server.version.lock().unwrap() = version;
    speaks(Some(pf_invite::VERSION - 1));
    let every = Duration::from_millis(50);
    let host = &FakeHost::start(&server, every);
    host.invites.create(in_an_hour(), GRANT).unwrap();
    let becomes = |state| eventually("the state changes", move || host.state() == state);
    becomes(InviteState::ServerOutdated).await;
    speaks(None);
    becomes(InviteState::Registered).await;
    speaks(Some(pf_invite::VERSION + 1));
    becomes(InviteState::HostOutdated).await;
    tokio::time::sleep(every * 20).await;
    assert_eq!(host.state(), InviteState::HostOutdated, "it answers");
}

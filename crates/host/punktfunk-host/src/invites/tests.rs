//! The store and the links on their own, and the registration loop against the invite server's
//! own logic ([`pf_invite::relay::Relay`]) over loopback sockets.

use super::server::{run, REGISTER_EVERY};
use super::*;
use pf_invite::relay::{Config, Relay};
use pf_invite::Message;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

const ACCESS: Access = Access {
    grants: 0x3f,
    expires_unix: None,
    until_disconnect: false,
};

fn open_at(path: PathBuf, server: impl Fn() -> String + Send + Sync + 'static) -> Invites {
    let host = LinkHost {
        fp: &"ab".repeat(32),
        pq: &"cd".repeat(32),
        name: "Anna's PC & co",
    };
    Invites::open(path, server, None, host)
}

fn file() -> PathBuf {
    crate::test_support::scratch().join("invites.json")
}

fn in_an_hour() -> i64 {
    crate::clock::unix_secs() + 3600
}

#[test]
fn an_invite_survives_a_restart_in_an_owner_only_file() {
    let path = file();
    let made = open_at(path.clone(), String::new)
        .create(in_an_hour(), ACCESS)
        .unwrap();
    let again = open_at(path.clone(), String::new);
    let [kept] = &again.list()[..] else {
        panic!("one invite")
    };
    assert_eq!(kept.id, made.id);
    assert_eq!((kept.secret, kept.token), (made.secret, made.token));
    assert_eq!(kept.expires_unix, made.expires_unix);
    assert!(kept.access == ACCESS);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(again.close(&made.id).unwrap());
    assert!(!again.close(&made.id).unwrap());
    assert!(open_at(path, String::new).list().is_empty());
}

#[test]
fn an_ended_invite_is_not_open() {
    let invites = open_at(file(), String::new);
    let now = crate::clock::unix_secs();
    invites.create(now, ACCESS).unwrap();
    let open = invites.create(now + 3600, ACCESS).unwrap();
    let ids: Vec<_> = invites.list().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, [open.id]);
}

#[test]
fn a_failed_save_leaves_the_invites_as_they_were() {
    // The store's own path is a directory, so no file can take its place.
    let path = crate::test_support::scratch();
    std::fs::write(path.join("in the way"), "").unwrap();
    let invites = open_at(path, String::new);
    assert!(invites.create(in_an_hour(), ACCESS).is_err());
    assert!(invites.list().is_empty());
}

#[test]
fn the_link_names_the_server_the_host_and_its_pins() {
    let invites = open_at(file(), || " invite.example.org:9000 ".into());
    let mut invite = invites.create(in_an_hour(), ACCESS).unwrap();
    invite.secret = *b"0123456789";
    let (link, web) = invites.links(&invite).unwrap();
    let rest = format!(
        "60RK4CSM6MV3EE1S?server=invite.example.org:9000&fp={}&pq={}&name=Anna%27s%20PC%20%26%20co",
        "ab".repeat(32),
        "cd".repeat(32)
    );
    assert_eq!(link, format!("punktfunk://invite/{rest}"));
    assert_eq!(web, format!("https://punktfunk.unom.io/invite#{rest}"));
    let code = link["punktfunk://invite/".len()..].split('?').next();
    assert_eq!(
        pf_invite::parse_link_code(code.unwrap()),
        Some(invite.secret)
    );
    assert!(open_at(file(), String::new).links(&invite).is_none());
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
        "a/b",
        "a&fp=1",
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

/// An invite server on a loopback socket, with a clock the test can move on.
struct FakeServer {
    addr: SocketAddr,
    relay: Mutex<Relay>,
    start: std::time::Instant,
    skew: Mutex<Duration>,
    /// The kinds of packet that arrived, in order.
    got: Mutex<Vec<&'static str>>,
}

impl FakeServer {
    /// `answers`: false for a server that only listens.
    fn start(answers: bool) -> Arc<Self> {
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
        });
        let this = server.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 2048];
            while let Ok((len, from)) = socket.recv_from(&mut buf) {
                this.got.lock().unwrap().push(kind(&buf[..len]));
                if !answers {
                    continue;
                }
                for (to, packet) in this.handle(from, &buf[..len]) {
                    let _ = socket.send_to(&packet, to);
                }
            }
        });
        server
    }

    fn handle(&self, from: SocketAddr, datagram: &[u8]) -> Vec<(SocketAddr, Vec<u8>)> {
        let now = self.start.elapsed() + *self.skew.lock().unwrap();
        let mut out = Vec::new();
        let mut relay = self.relay.lock().unwrap();
        relay.handle(now, from, datagram, &mut out);
        out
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
struct FakeHost {
    invites: Arc<Invites>,
    setting: Arc<Mutex<String>>,
    addr: SocketAddr,
    _endpoint: quinn::Endpoint,
}

impl FakeHost {
    fn start(server: &FakeServer, every: Duration) -> Self {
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
        let chosen = setting.clone();
        let invites = Arc::new(open_at(file(), move || chosen.lock().unwrap().clone()));
        let addr = socket.local_addr().unwrap();
        tokio::spawn(run(invites.clone(), Arc::new(socket), packets, every));
        FakeHost {
            invites,
            setting,
            addr,
            _endpoint: endpoint,
        }
    }

    fn state(&self) -> InviteState {
        self.invites.list()[0].state()
    }
}

async fn eventually(what: &str, holds: impl Fn() -> bool) {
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
    let first = host.invites.create(in_an_hour(), ACCESS).unwrap();
    let second = host.invites.create(in_an_hour(), ACCESS).unwrap();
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
    let invite = host.invites.create(in_an_hour(), ACCESS).unwrap();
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
    let invite = host.invites.create(in_an_hour(), ACCESS).unwrap();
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
    let invite = host.invites.create(soon, ACCESS).unwrap();
    eventually("registered", || server.knows(&invite)).await;
    eventually("forgotten", || !server.knows(&invite)).await;
    assert_eq!(std::fs::read(&host.invites.path).unwrap(), b"[]");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_server_setting_moves_the_invites_there() {
    let (old, new) = (FakeServer::start(true), FakeServer::start(true));
    let host = FakeHost::start(&old, REGISTER_EVERY);
    let invite = host.invites.create(in_an_hour(), ACCESS).unwrap();
    eventually("registered", || old.knows(&invite)).await;
    *host.setting.lock().unwrap() = new.addr.to_string();
    host.invites.server_changed();
    eventually("at the new server", || new.knows(&invite)).await;
    eventually("not at the old one", || !old.knows(&invite)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_never_answers_shows_on_the_invite() {
    let server = FakeServer::start(false);
    let host = FakeHost::start(&server, Duration::from_millis(50));
    host.invites.create(in_an_hour(), ACCESS).unwrap();
    assert_eq!(host.state(), InviteState::Connecting);
    eventually("no answer", || host.state() == InviteState::NoAnswer).await;
}

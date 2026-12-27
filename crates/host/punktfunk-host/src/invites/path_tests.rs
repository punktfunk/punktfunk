//! What a seat's host does for an invited device: it asks the invite server for its own address
//! and punches to the device, with its own invites refused.

use super::server::{MAX_PUNCHES, PATH_WITHIN, PUNCH_FOR, REGISTER_EVERY};
use super::tests::{chosen, eventually, in_an_hour, open_with, FakeHost, FakeServer, GRANT};
use super::*;
use pf_invite::Message;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};

const TAG: [u8; 8] = [0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];

/// A host that refuses invites, as a seat's host does.
async fn seat_host(server: &FakeServer) -> FakeHost {
    let host = FakeHost::start(server, REGISTER_EVERY);
    *host.refused.lock().unwrap() = Some(Code("invite_seats"));
    host.opens_paths().await;
    host
}

fn v4(addr: SocketAddr) -> SocketAddrV4 {
    match addr {
        SocketAddr::V4(addr) => addr,
        SocketAddr::V6(_) => panic!("{addr} is IPv6"),
    }
}

fn socket() -> (UdpSocket, SocketAddrV4) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let wait = Some(Duration::from_secs(5));
    socket.set_read_timeout(wait).unwrap();
    let addr = v4(socket.local_addr().unwrap());
    (socket, addr)
}

/// The tag of every punch that arrived at `device` since the last look.
fn punches(device: &UdpSocket) -> Vec<[u8; 8]> {
    device.set_nonblocking(true).unwrap();
    let mut buf = [0; 2048];
    std::iter::from_fn(|| device.recv(&mut buf).ok().map(|len| buf[..len].to_vec()))
        .map(|packet| match Message::decode(&packet) {
            Ok(Message::Punch {
                tag,
                answers: false,
            }) => tag,
            other => panic!("not a punch: {other:?}"),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seat_s_host_opens_a_path_and_registers_nothing() {
    let server = FakeServer::start(true);
    let host = seat_host(&server).await;
    // One the file still holds from a time without seats.
    host.invites.create(in_an_hour(), GRANT).unwrap();
    let (device, at) = socket();
    let path = host.invites.open_path(v4(server.addr), at, TAG).await;
    assert_eq!(path, Some(v4(host.addr)));
    let count = Mutex::new(0);
    eventually("punched to", || {
        let got = punches(&device);
        assert!(got.iter().all(|tag| *tag == TAG));
        *count.lock().unwrap() += got.len();
        *count.lock().unwrap() > 5
    })
    .await;
    let got = server.got.lock().unwrap().clone();
    assert!(got.iter().all(|kind| *kind == "Hello"), "{got:?}");
    assert_eq!(host.invites.list()[0].state(), InviteState::Connecting);
    assert_eq!(host.invites.seen_at(), Addrs::default());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_server_gives_no_answer_while_the_punch_goes_on() {
    let server = FakeServer::start(false);
    let host = seat_host(&server).await;
    let (device, at) = socket();
    let open = async |tag| {
        let asked = Instant::now();
        let path = host.invites.open_path(v4(server.addr), at, tag).await;
        assert_eq!(path, None);
        assert!(asked.elapsed() >= PATH_WITHIN, "{:?}", asked.elapsed());
        asked + PUNCH_FOR
    };
    let first_ends = open(TAG).await;
    // One each 40 ms, on a machine that may be busy.
    let got = punches(&device);
    assert!((25..=52).contains(&got.len()), "{}", got.len());
    // One each 250 ms.
    let got = server.got.lock().unwrap().clone();
    assert!((4..=8).contains(&got.len()), "{got:?}");
    assert!(got.iter().all(|kind| *kind == "Hello"), "{got:?}");

    // The second ask starts the 5 s again, with its own tag.
    let ends = open([9; 8]).await;
    tokio::time::sleep_until(first_ends + Duration::from_millis(500)).await;
    punches(&device);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = punches(&device);
    assert!(got.len() > 5 && got.iter().all(|tag| *tag == [9; 8]));
    tokio::time::sleep_until(ends + Duration::from_millis(500)).await;
    punches(&device);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(punches(&device).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ninth_device_gets_no_path_while_eight_do() {
    let server = FakeServer::start(false);
    let host = seat_host(&server).await;
    let devices: Vec<_> = (0..=MAX_PUNCHES).map(|_| socket()).collect();
    let (ninth, eight) = devices.split_last().unwrap();
    let mut asks = tokio::task::JoinSet::new();
    let mut ask = |at| {
        let (invites, server) = (host.invites.clone(), v4(server.addr));
        asks.spawn(async move { invites.open_path(server, at, TAG).await });
    };
    eight.iter().for_each(|(_, at)| ask(*at));
    let mut buf = [0; 64];
    for (device, _) in eight {
        device.recv(&mut buf).unwrap();
    }
    let asked = Instant::now();
    let path = host.invites.open_path(v4(server.addr), ninth.1, TAG).await;
    assert_eq!(path, None);
    assert!(asked.elapsed() < PATH_WITHIN / 2, "{:?}", asked.elapsed());
    // One of the eight that asks again is no ninth.
    let asked = Instant::now();
    let path = host
        .invites
        .open_path(v4(server.addr), eight[0].1, TAG)
        .await;
    assert_eq!(path, None);
    assert!(asked.elapsed() >= PATH_WITHIN, "{:?}", asked.elapsed());
    asks.join_all().await;
    assert!(punches(&ninth.0).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_server_that_was_asked_answers() {
    let host = seat_host(&FakeServer::start(false)).await;
    let ((server, at), (stranger, _), (_device, device)) = (socket(), socket(), socket());
    let invites = host.invites.clone();
    let path = tokio::spawn(async move { invites.open_path(at, device, TAG).await });
    let mut buf = [0; 2048];
    let len = server.recv(&mut buf).unwrap();
    assert_eq!(Message::decode(&buf[..len]), Ok(Message::Hello));
    let say = |from: &UdpSocket, addr: &str| {
        let addr = addr.parse().unwrap();
        let cookie = [7; 16];
        let packet = Message::Cookie { cookie, addr }.encode();
        from.send_to(&packet, host.addr).unwrap();
    };
    say(&stranger, "192.0.2.1:1");
    say(&server, "[2001:db8::1]:2");
    say(&server, "192.0.2.3:3");
    let said = path.await.unwrap();
    assert_eq!(said, Some("192.0.2.3:3".parse().unwrap()));
}

#[tokio::test]
async fn a_host_that_serves_nothing_opens_no_path() {
    let path = crate::test_support::scratch().join("invites.json");
    let np = NativePairing::load_with(Some(path.with_file_name("paired.json")), None, false);
    let invites = open_with(path, chosen, Arc::new(np.unwrap()));
    let any = "192.0.2.1:1".parse().unwrap();
    assert_eq!(invites.open_path(any, any, TAG).await, None);
}

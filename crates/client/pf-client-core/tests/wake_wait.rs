//! `wake_and_wait` against a QUIC endpoint on loopback: the wait ends where the host answers
//! as itself, and a stranger at its address never ends it.
#![cfg(desktop)]

use pf_client_core::connect::wake_and_wait_with;
use pf_client_core::orchestrate::{wake_and_wait, HostTarget, Woken};
use pf_client_core::trust::{AddedAddr, KnownHost};
use punktfunk_core::quic::{endpoint, v2::registry::ALPN};
use std::time::Duration;

/// A host on loopback under `identity`. It answers handshakes until the runtime drops, which
/// frees the port.
fn serve(port: u16, identity: &(String, String)) -> tokio::runtime::Runtime {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let addr = ([127, 0, 0, 1], port).into();
    let (cert, key) = identity;
    let certs = endpoint::host_certs_minting_mldsa87(cert, key).unwrap();
    let (ep, _media) = {
        let _in_runtime = rt.enter();
        endpoint::server_shared(addr, certs, Duration::from_secs(5), &[ALPN]).unwrap()
    };
    rt.spawn(async move {
        while let Some(incoming) = ep.accept().await {
            tokio::spawn(async move {
                let _ = incoming.await;
            });
        }
    });
    rt
}

#[test]
fn a_wake_wait_ends_where_the_host_answers_as_itself() {
    let identity = endpoint::generate_identity().unwrap();
    let pin = punktfunk_core::fp::hex(&endpoint::fingerprint_of_pem(&identity.0).unwrap());
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // No MAC: the wait asks for packets on its own cadence and this test sends none.
    let host = HostTarget::typed("Desk".into(), "127.0.0.1".into(), port).dialing(&pin);

    // A stranger holds the address, as after a lease moved: the wait keeps going.
    let stranger = serve(port, &endpoint::generate_identity().unwrap());
    let probe = punktfunk_core::client::NativeClient::probe_identity;
    let there = probe("127.0.0.1", port, Duration::from_millis(900));
    assert!(there.is_some_and(|fp| punktfunk_core::fp::hex(&fp) != pin));
    let mut ticks = 0;
    let woken = wake_and_wait(&host, |_| {
        ticks += 1;
        ticks < 3
    });
    assert_eq!(woken, Woken::Stopped);
    drop(stranger);

    // Nothing listens, then the host comes up during the wait: it ends there.
    let up = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        serve(port, &identity)
    });
    let mut packets = 0;
    let woken = wake_and_wait(&host, |tick| {
        packets += u32::from(tick.send_packet);
        true
    });
    let Woken::At(at) = woken else {
        panic!("the wait ended as {woken:?}");
    };
    assert_eq!((at.addr.as_str(), at.port), ("127.0.0.1", port));
    assert_eq!(at.pin(), Some(pin.as_str()));
    assert!(packets >= 1, "the first tick asks for a packet");
    drop(up.join().unwrap());
}

/// A saved address that is silent neither hides the host at another address its card knows nor
/// holds up its answer, and the seconds count on while a probe is out.
#[test]
fn a_wake_wait_finds_the_host_at_another_known_address() {
    let identity = endpoint::generate_identity().unwrap();
    let pin = punktfunk_core::fp::hex(&endpoint::fingerprint_of_pem(&identity.0).unwrap());
    let bind = || std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    // Bound and never read: it takes packets and says nothing.
    let silent = bind();
    let port = bind().local_addr().unwrap().port();
    let addr = || "127.0.0.1".to_string();
    let record = KnownHost {
        addr: addr(),
        port: silent.local_addr().unwrap().port(),
        fp_hex: pin.clone(),
        added_addrs: vec![AddedAddr { addr: addr(), port }],
        ..Default::default()
    };
    let host = HostTarget::typed("Desk".into(), addr(), record.port).dialing(&pin);
    let up = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2500));
        serve(port, &identity)
    });
    let mut seconds = Vec::new();
    let probe = Duration::from_secs(20);
    let started = std::time::Instant::now();
    let woken = wake_and_wait_with(
        &host,
        Some(&record),
        probe,
        || None,
        |tick| {
            seconds.push(tick.seconds);
            true
        },
    );
    assert!(started.elapsed() < probe, "the silent address held it up");
    let Woken::At(at) = woken else {
        panic!("the wait ended as {woken:?}");
    };
    assert_eq!(at.port, port);
    assert_eq!(seconds[..3], [0, 1, 2]);
    drop(up.join().unwrap());
}

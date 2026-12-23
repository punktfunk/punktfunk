//! A wake against hosts that answer QUIC handshakes on loopback.
use punktfunk_core::quic::endpoint::{self, fingerprint_of_pem, generate_identity};
use punktfunk_core::quic::v2::registry::ALPN;

use super::*;

/// A host on loopback under `identity`, and its port. It answers handshakes until the runtime
/// drops.
fn answer_as(identity: &(String, String)) -> (tokio::runtime::Runtime, u16) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let certs = endpoint::host_certs_minting_mldsa87(&identity.0, &identity.1).unwrap();
    let (ep, _media) = {
        let _in_runtime = rt.enter();
        let any_port = ([127, 0, 0, 1], 0).into();
        endpoint::server_shared(any_port, certs, Duration::from_secs(5), &[ALPN]).unwrap()
    };
    let port = ep.local_addr().unwrap().port();
    rt.spawn(async move {
        while let Some(incoming) = ep.accept().await {
            tokio::spawn(async move {
                let _ = incoming.await;
            });
        }
    });
    (rt, port)
}

/// A woken host came up where its advert says, and another machine answers at its saved
/// address. The wake ends at the host, and its record moves there: the shell dials the row.
#[test]
fn a_wake_ends_where_the_host_itself_answers() {
    let identity = generate_identity().unwrap();
    let pin = fingerprint_of_pem(&identity.0).unwrap();
    let (_host, came_up) = answer_as(&identity);
    let (_stranger, saved) = answer_as(&generate_identity().unwrap());
    let mut desk = paired("Desk", "127.0.0.1", pin);
    // A wake address that does not parse sends no packet.
    (desk.port, desk.mac) = (saved, vec!["none".into()]);
    let mut run = Run::new(hosts(vec![desk]));
    let mut heard = advert("127.0.0.1", &hex(&pin));
    heard.port = came_up;
    run.air.borrow_mut().adverts = vec![heard];
    run.serve();
    run.send(ConsoleCmd::Wake {
        key: hex(&pin),
        then_connect: true,
        req: RequestKey::default(),
    });
    let online = |run: &Run| run.handles.console.wake().is_some_and(|w| w.online);
    run.until("the woken host", online);
    assert_eq!(run.doc().known_hosts[0].port, came_up);
}

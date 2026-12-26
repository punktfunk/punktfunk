//! Friend invites on bytes anyone on the internet can send: the decoder that the host, a device
//! and the invite server share, and the server's rules behind it.
//!
//! What decodes must encode to bytes that decode the same, and the server's answer must never be
//! larger than its request. An input runs through the server as it stands and once more with the
//! sender's cookie in place, which no fuzzer guesses. The token of the open invite is zeros, and
//! the id that follows it is written in too, so inputs reach the knock and the answer.
#![no_main]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use pf_invite::relay::{Config, Relay};
use pf_invite::{invite_id, Message};

const NOW: Duration = Duration::from_secs(1000);

fn handle(relay: &mut Relay, datagram: &[u8]) -> Vec<(SocketAddr, Vec<u8>)> {
    let from = SocketAddr::from((Ipv4Addr::new(203, 0, 113, 7), 9770));
    let mut out = Vec::new();
    relay.handle(NOW, from, datagram, &mut out);
    for (_, reply) in &out {
        assert!(reply.len() <= datagram.len(), "a reply over its request");
        assert!(Message::decode(reply).is_ok(), "the server sends messages");
    }
    out
}

fuzz_target!(|data: &[u8]| {
    if let Ok(message) = Message::decode(data) {
        assert_eq!(Message::decode(&message.encode()), Ok(message));
    }

    let mut relay = Relay::new(Config::default(), [0x42; 32]);
    handle(&mut relay, data);
    let hello = handle(&mut relay, &Message::Hello.encode());
    let Ok(Message::Cookie { cookie, .. }) = Message::decode(&hello[0].1) else {
        panic!("a Hello gets a cookie");
    };
    let (token, knock_id) = ([0; 16], [0; 16]);
    let invite_id = invite_id(&token);
    let sealed = &[0; 28];
    for message in [
        Message::Register {
            cookie,
            invite_id,
            token,
        },
        Message::Knock {
            cookie,
            invite_id,
            knock_id,
            sealed,
        },
    ] {
        assert_eq!(handle(&mut relay, &message.encode()).len(), 1);
    }

    // The cookie follows the seven bytes of the header, and the id follows the cookie.
    let mut data = data.to_vec();
    if let Some(place) = data.get_mut(7..33) {
        place.copy_from_slice(&[&cookie[..], &invite_id].concat());
    }
    handle(&mut relay, &data);
    relay.tick(NOW + Duration::from_secs(60));
});

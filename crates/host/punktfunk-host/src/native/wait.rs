//! How a device waits for something that the host has to finish first: an operator's approval, an
//! unlock, a seat or its host. One function tells it `Pending` meanwhile and notices when it goes.

use super::*;

/// How a device ended its own wait.
#[derive(Debug, PartialEq)]
pub(super) enum Gone {
    /// Its connection closed.
    Left,
    /// It stopped the stream, or took no `Pending` for a whole period.
    StoppedReading,
}

/// What `until` gives, with `Pending` to the device at each tick of `ticks` meanwhile. The frame
/// carries `device`, the fingerprint that the console shows for it. Without `send`, a tick sends
/// nothing. Errs when the device ends the wait first. `until` is dropped then, so a caller that
/// needs it afterwards lends it.
///
/// A wait that polls calls this for each tick of its poll, always with the same `ticks`, and looks
/// between two calls. During a look nothing is sent, and a device that leaves is noticed after it.
pub(super) async fn pending_while<T>(
    conn: &link::SessionLink,
    mut send: Option<&mut link::CtlSend>,
    device: Option<[u8; 32]>,
    ticks: &mut tokio::time::Interval,
    until: impl std::future::Future<Output = T>,
) -> Result<T, Gone> {
    let pending = v2msg::Pending { device };
    tokio::pin!(until);
    loop {
        tokio::select! {
            done = &mut until => return Ok(done),
            _ = conn.closed() => return Err(Gone::Left),
            _ = ticks.tick() => {
                let Some(send) = send.as_deref_mut() else {
                    continue;
                };
                // Bounded: a device that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(send, &pending);
                if !matches!(tokio::time::timeout(ticks.period(), sent).await, Ok(Ok(_))) {
                    return Err(Gone::StoppedReading);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::{endpoint, v2::io as v2io};
    use std::time::{Duration, Instant};

    /// The first `Pending` leaves at the first tick and the next one a period later. A device that
    /// stops its stream then ends the wait at the tick after.
    #[tokio::test]
    async fn a_waiting_device_hears_every_tick_until_it_stops_reading() {
        const EVERY: Duration = Duration::from_secs(1);
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let client = endpoint::client_insecure().unwrap();
        let (host, device) = tokio::join!(
            async { server.accept().await.expect("incoming").await.unwrap() },
            async { client.connect(addr, "punktfunk").unwrap().await.unwrap() },
        );
        let media = Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        let v2 = link::V2Link::new(host.clone(), media);
        let conn = link::SessionLink::QuicV2(host.clone(), Arc::new(v2));
        let mut send = link::CtlSend::Quic(host.open_uni().await.unwrap());

        let started = Instant::now();
        let hears = async {
            let mut recv = device.accept_uni().await.unwrap();
            let mut heard = Vec::new();
            for _ in 0..2 {
                let (ty, body) = v2io::read_one_frame(&mut recv).await.unwrap();
                let frame = v2msg::decode::<v2msg::Pending>(ty, &body).expect("Pending");
                assert_eq!(frame.device, Some([7; 32]));
                heard.push(started.elapsed());
            }
            recv.stop(0u32.into()).unwrap();
            heard
        };
        let mut ticks = tokio::time::interval(EVERY);
        let waits = pending_while(
            &conn,
            Some(&mut send),
            Some([7; 32]),
            &mut ticks,
            std::future::pending::<()>(),
        );
        let both = async { tokio::join!(hears, waits) };
        let (heard, ended) = tokio::time::timeout(EVERY * 20, both)
            .await
            .expect("the wait ends");
        assert!(heard[0] < EVERY, "{heard:?}");
        assert!(heard[1] >= EVERY, "{heard:?}");
        assert_eq!(ended, Err(Gone::StoppedReading));
        assert!(started.elapsed() < EVERY * 3, "{:?}", started.elapsed());
    }
}

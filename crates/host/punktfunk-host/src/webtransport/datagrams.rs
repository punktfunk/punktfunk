//! [`Transport`] over one browser's WebTransport datagrams, host side.
//!
//! Send-only. The session pump is synchronous, on its own thread, and calls `send_gso` from the
//! pacer; `Connection::send_datagram` is itself non-blocking, so this is one call deep. The
//! pump's read side is never used on the host — every inbound datagram (input, mic, reports) is
//! read by the session's own loop through `SessionLink::read_datagram`, on both carriers — so
//! `recv` here is honestly empty rather than a second consumer racing that loop.
//!
//! Nothing here knows about video. The whole point of `Transport` being a trait is that
//! `punktfunk_core::session::Session` cannot tell this from a UDP socket.

use crate::native::link::V2Session;
use punktfunk_core::config::{DATAGRAM_QUEUE_OVERHEAD, DATAGRAM_SEND_BUFFER};
use punktfunk_core::transport::Transport;
use std::io;
use std::sync::Arc;
use wtransport::Connection;

/// Space kept free in the QUIC datagram send buffer so video bursts never evict audio or
/// `HostTiming` datagrams sharing the browser connection (matches the native plane's audio/HID
/// datagram budget).
const SHARED_CONTROL_HEADROOM: usize = DATAGRAM_SEND_BUFFER;
/// Maximum bytes `wtransport` prepends for the HTTP/3 WebTransport quarter-stream-id varint.
const WT_DGRAM_PREFIX_MAX: usize = 8;

/// Whether a media datagram of `payload_len` bytes fits in `space` without triggering quinn's
/// drop-oldest eviction (which would silently displace older queued video, audio, or timing
/// datagrams while returning `Ok(())`).
fn fits_without_eviction(space: usize, payload_len: usize) -> bool {
    let needed = payload_len
        .saturating_add(WT_DGRAM_PREFIX_MAX)
        .saturating_add(DATAGRAM_QUEUE_OVERHEAD)
        .saturating_add(SHARED_CONTROL_HEADROOM);
    space >= needed
}

/// The pump's view of one browser connection.
pub(crate) struct WebTransportPlane {
    conn: Connection,
    v2: Arc<V2Session>,
}

impl WebTransportPlane {
    pub(crate) fn new(conn: Connection, v2: Arc<V2Session>) -> WebTransportPlane {
        WebTransportPlane { conn, v2 }
    }

    pub(crate) fn v2(&self) -> &Arc<V2Session> {
        &self.v2
    }

    /// Send `packet` as a `DGRAM_MEDIA` datagram, built in `d`. `false` when the connection would
    /// not take it without evicting older queued datagrams.
    fn send_media(&self, d: &mut Vec<u8>, packet: &[u8]) -> bool {
        d.clear();
        punktfunk_core::quic::v2::field::put_varint(
            d,
            punktfunk_core::quic::v2::registry::DGRAM_MEDIA,
        );
        d.extend_from_slice(packet);
        if !fits_without_eviction(
            self.conn.quic_connection().datagram_send_buffer_space(),
            d.len(),
        ) {
            return false;
        }
        self.conn.send_datagram(d.as_slice()).is_ok()
    }
}

impl Transport for WebTransportPlane {
    /// `Ok(false)` for a datagram the connection would not take — the same lossy contract a full
    /// UDP send buffer has, which the caller counts and FEC covers. Each media packet goes out as
    /// a `DGRAM_MEDIA` datagram.
    fn send(&self, packet: &[u8]) -> io::Result<bool> {
        Ok(self.send_media(&mut Vec::with_capacity(1 + packet.len()), packet))
    }

    /// [`send`](Self::send) for each packet, all built in one buffer, stopping at the first
    /// refusal per [`Transport::send_batch`].
    fn send_batch(&self, packets: &[&[u8]]) -> io::Result<usize> {
        let mut d = Vec::new();
        Ok(packets
            .iter()
            .take_while(|p| self.send_media(&mut d, p))
            .count())
    }

    /// Nothing, always: the session loop owns inbound datagrams (see the module doc).
    fn recv(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tail-drop refuses a media shard before quinn's drop-oldest eviction can displace older
    /// queued video or audio/timing datagrams sharing the connection.
    #[test]
    fn media_tail_drops_before_evicting_shared_control_headroom() {
        let shard = 1_200;
        let exact = shard + WT_DGRAM_PREFIX_MAX + DATAGRAM_QUEUE_OVERHEAD + SHARED_CONTROL_HEADROOM;
        assert!(fits_without_eviction(exact, shard));
        assert!(!fits_without_eviction(exact - 1, shard));
        assert!(!fits_without_eviction(SHARED_CONTROL_HEADROOM, shard));
        assert!(!fits_without_eviction(0, 1));
    }

    /// `send_media` and `send_batch` refuse new media packets once the buffer reaches the shared
    /// control headroom, stop the batch at the first refusal, and keep earlier queued datagrams
    /// intact instead of letting quinn evict them.
    #[tokio::test]
    async fn send_media_tail_drops_and_stops_batch_before_evicting_queued_datagrams() {
        let identity = wtransport::Identity::self_signed(["localhost"]).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let loopback: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server_cfg = wtransport::ServerConfig::builder()
            .with_bind_address(loopback)
            .with_identity(identity)
            .build();
        let server = wtransport::Endpoint::server(server_cfg).unwrap();
        let port = server.local_addr().unwrap().port();
        let client_cfg = wtransport::ClientConfig::builder()
            .with_bind_address(loopback)
            .with_server_certificate_hashes([cert])
            .build();
        let client_ep = wtransport::Endpoint::client(client_cfg).unwrap();

        let (server_conn, client_conn) = tokio::join!(
            async {
                let incoming = server.accept().await;
                incoming.await.unwrap().accept().await.unwrap()
            },
            async {
                client_ep
                    .connect(format!("https://127.0.0.1:{port}/pf2"))
                    .await
                    .unwrap()
            }
        );

        let plane = WebTransportPlane::new(server_conn.clone(), Arc::new(V2Session::new()));
        // Queue a non-media sentinel first; tail-drop must preserve it instead of letting quinn
        // evict the oldest datagram in the send buffer.
        server_conn.send_datagram(b"audio-sentinel").unwrap();

        let big = vec![0xAAu8; 900];
        let tiny = vec![0xBBu8; 8];
        // Exceed quinn's default 1 MiB datagram send buffer (~1,500 × 900 B = 1.35 MB) with a
        // trailing tiny packet: once a large packet is refused, `send_batch` must stop early
        // rather than accepting the trailing tiny packet.
        let mut packets: Vec<&[u8]> = vec![big.as_slice(); 1_500];
        packets.push(tiny.as_slice());

        let sent = plane.send_batch(&packets).unwrap();
        assert!(
            sent > 0 && sent < packets.len() - 1,
            "expected tail-drop before filling quinn's datagram buffer, got sent={sent}/{}",
            packets.len()
        );
        // A subsequent send on the full buffer is refused as well.
        assert!(!plane.send(&big).unwrap());
        // The first queued datagram was never evicted by quinn's drop-oldest policy.
        let first = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client_conn.receive_datagram(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(first.payload().as_ref(), b"audio-sentinel");
    }
}

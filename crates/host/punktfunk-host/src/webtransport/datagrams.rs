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
use punktfunk_core::transport::Transport;
use std::io;
use std::sync::Arc;
use wtransport::Connection;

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
    /// not take it.
    fn send_media(&self, d: &mut Vec<u8>, packet: &[u8]) -> bool {
        d.clear();
        punktfunk_core::quic::v2::field::put_varint(
            d,
            punktfunk_core::quic::v2::registry::DGRAM_MEDIA,
        );
        d.extend_from_slice(packet);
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

    /// [`send`](Self::send) for each packet, all built in one buffer.
    fn send_batch(&self, packets: &[&[u8]]) -> io::Result<usize> {
        let mut d = Vec::new();
        Ok(packets
            .iter()
            .filter(|p| self.send_media(&mut d, p))
            .count())
    }

    /// Nothing, always: the session loop owns inbound datagrams (see the module doc).
    fn recv(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

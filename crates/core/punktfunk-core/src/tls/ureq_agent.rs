//! A blocking [`ureq::Agent`] over a caller-supplied [`rustls::ClientConfig`].
//! ureq's `TlsConfig` exposes roots, a client cert, and an off-switch, but no
//! [`ServerCertVerifier`](rustls::client::danger::ServerCertVerifier) hook, so
//! [`PinVerify`](super::PinVerify) cannot use the default agent.
//!
//! The default agent validates against webpki roots, which a self-signed host
//! cert never satisfies. Handshake, verifier, and cipher suites live in the
//! `ClientConfig` the caller hands in; this module is transport glue.

use std::io::{Read as _, Write as _};
use std::sync::Arc;

use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, TcpConnector,
    Transport, TransportAdapter,
};

/// HTTPS via `tls` verbatim. Other knobs (timeouts, redirects, buffers) come
/// from `config`, built by the caller via [`ureq::Agent::config_builder`].
pub fn agent(tls: Arc<rustls::ClientConfig>, config: ureq::config::Config) -> ureq::Agent {
    let connector = TcpConnector::default().chain(PinnedTlsConnector { config: tls });
    ureq::Agent::with_parts(config, connector, DefaultResolver::default())
}

struct PinnedTlsConnector {
    config: Arc<rustls::ClientConfig>,
}

impl std::fmt::Debug for PinnedTlsConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedTlsConnector").finish()
    }
}

impl<In: Transport> Connector<In> for PinnedTlsConnector {
    type Out = Either<In, PinnedTlsTransport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else {
            // Unreachable via `agent()` above, which always chains onto a TcpConnector.
            return Err(ureq::Error::Tls("no chained transport to wrap in TLS"));
        };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }

        let host = details
            .uri
            .authority()
            .ok_or(ureq::Error::Tls("uri has no authority"))?
            .host();
        // An IPv6 literal keeps its URI brackets in `host()`; a server name never has them.
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let name: rustls::pki_types::ServerName<'_> = host
            .try_into()
            .map_err(|_| ureq::Error::Tls("invalid DNS name"))?;
        let conn = rustls::ClientConnection::new(self.config.clone(), name.to_owned())?;
        let stream = rustls::StreamOwned {
            conn,
            sock: TransportAdapter::new(transport.boxed(), details.current_time.clone()),
        };
        let buffers = LazyBuffers::new(
            details.config.input_buffer_size(),
            details.config.output_buffer_size(),
        );
        Ok(Some(Either::B(PinnedTlsTransport { buffers, stream })))
    }
}

struct PinnedTlsTransport {
    buffers: LazyBuffers,
    stream: rustls::StreamOwned<rustls::ClientConnection, TransportAdapter>,
}

impl std::fmt::Debug for PinnedTlsTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedTlsTransport").finish()
    }
}

impl Transport for PinnedTlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output)?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Answers `n` loopback connections with "ok" and returns the port.
    fn serve(server: Arc<rustls::ServerConfig>, n: usize) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..n {
                let (tcp, _) = listener.accept().unwrap();
                let conn = rustls::ServerConnection::new(server.clone()).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, tcp);
                // A client that rejects the certificate ends the handshake, and this read fails.
                if tls.read(&mut [0u8; 1024]).is_ok() {
                    let _ = tls.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                    );
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
        });
        port
    }

    #[test]
    fn a_get_reads_the_pinned_host_and_no_other() {
        crate::tls::install_default_provider();
        let id = rcgen::generate_simple_self_signed(vec!["punktfunk".into()]).unwrap();
        let cert = rustls::pki_types::CertificateDer::from(id.cert);
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(id.signing_key.serialize_der());
        let server = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key.into())
            .unwrap();
        let port = serve(Arc::new(server), 2);
        let get = |pin: [u8; 32]| {
            let verify = crate::tls::PinVerify::new(Some(pin));
            let tls = crate::tls::pinned_builder(verify)
                .unwrap()
                .with_no_client_auth();
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .build();
            agent(Arc::new(tls), config)
                .get(format!("https://127.0.0.1:{port}/"))
                .call()
                .and_then(|mut r| r.body_mut().read_to_string())
        };
        let pin = crate::tls::cert_fingerprint(&cert);
        assert_eq!(get(pin).unwrap(), "ok");
        let mut wrong = pin;
        wrong[0] ^= 0xff;
        assert!(get(wrong).is_err(), "another certificate must not be read");
    }
}
